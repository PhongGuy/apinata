//! The tree's undo and redo: deletes into the trash, moves and renames, newest first. A move
//! or rename is put back exactly, file names and seqs alike, so an undo leaves no diff.

use crate::ui::PushToast as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use apinata_core::{ItemPath, restore_blocker};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Context, Window, actions};

use super::batch::{Batch, Verb, redo_delete_ask};
use super::{Sidebar, UNDO_DELETE_CAP, UndoEntry, UndoState, ui};
use crate::command::{Command, Notice, NoticeKind, TreeOp, not_restored_why};
use crate::snapshot::DiskState;
use crate::stale::{is_within, rebase};
use crate::ui::ToastKind;
use crate::undo_toast::{UndoToast, toast_key};
use crate::workspace::Workspace;

actions!(
    sidebar,
    [
        /// Redoes the newest tree action Ctrl+Z took back.
        RedoInTree
    ]
);

/// Which stack a finished gesture lands on: an action and a redo go on the undo stack, an
/// undo on the redo stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Forward,
    Undo,
    Redo,
}

/// One item a command moved or renamed: where it is now, where it was, and the command, whose
/// record of names and seqs puts it back.
#[derive(Clone, Debug)]
pub(super) struct Placed {
    now: ItemPath,
    then: ItemPath,
    command: u64,
}

/// One entry of the undo or redo stack.
pub(super) enum TreeStep {
    /// Items deleted into the trash.
    Delete(UndoEntry),
    /// Items moved or renamed by one gesture, in the order they were sent.
    Placed {
        root: PathBuf,
        generation: u64,
        items: Vec<Placed>,
    },
    /// Items an undo brought back from the trash, which a redo deletes again.
    Retrash {
        root: PathBuf,
        generation: u64,
        items: Vec<ItemPath>,
    },
}

impl TreeStep {
    pub(super) fn instance(&self) -> (&Path, u64) {
        match self {
            TreeStep::Delete(d) => (&d.root, d.generation),
            TreeStep::Placed {
                root, generation, ..
            }
            | TreeStep::Retrash {
                root, generation, ..
            } => (root, *generation),
        }
    }

    /// Whether it is a delete whose restores are on their way, so it can't be undone again now.
    pub(super) fn is_restoring(&self) -> bool {
        matches!(self, TreeStep::Delete(d) if d.state == UndoState::Restoring)
    }

    // Every path the step names, for a move or rename both ends of it.
    pub(super) fn paths(&self) -> Vec<ItemPath> {
        match self {
            TreeStep::Delete(d) => d.trashed.iter().map(|(_, item)| item.clone()).collect(),
            TreeStep::Placed { items, .. } => (items.iter())
                .flat_map(|p| [p.now.clone(), p.then.clone()])
                .collect(),
            TreeStep::Retrash { items, .. } => items.clone(),
        }
    }

    // What is in the way of a refused delete when that holds for each of its items, else `None`.
    // It asks the disk, so every press sees the present state.
    fn blockers(&self) -> Option<Vec<ItemPath>> {
        match self {
            TreeStep::Delete(d) if d.state == UndoState::Refused => (d.trashed.iter())
                .map(|(_, item)| restore_blocker(&d.root, item).map(|b| b.at))
                .collect(),
            _ => None,
        }
    }
}

// One sent command of a gesture: its item, and where it ended once answered (`None` inside
// when it failed).
struct Sent {
    item: ItemPath,
    outcome: Option<Option<ItemPath>>,
}

/// The moves or renames one gesture sent, until every command has answered.
pub(super) struct Gesture {
    root: PathBuf,
    generation: u64,
    step: Step,
    sent: BTreeMap<u64, Sent>,
    // Whether a command failed after it may have written some files.
    halfway: bool,
}

impl Gesture {
    /// The collection instance the gesture was sent to.
    pub(super) fn instance(&self) -> (PathBuf, u64) {
        (self.root.clone(), self.generation)
    }

    fn finished(&self) -> bool {
        self.sent.values().all(|s| s.outcome.is_some())
    }
}

/// Whether the two are one path, or one lies inside the other.
pub(super) fn meet(a: &ItemPath, b: &ItemPath) -> bool {
    is_within(a, b) || is_within(b, a)
}

/// The commands whose records put `items` back.
pub(super) fn commands(items: &[Placed]) -> Vec<u64> {
    items.iter().map(|p| p.command).collect()
}

// Whether a step of this collection instance can still be undone or redone: it is open, and no
// panic stopped it.
fn can_apply(ws: &Workspace, (root, generation): (&Path, u64), cx: &App) -> bool {
    (ws.collections().iter())
        .any(|c| c.root() == root && c.generation() == generation && !c.stopped(cx))
}

fn bare(item: &ItemPath) -> &str {
    let name = item.file_name();
    name.strip_suffix(".yml").unwrap_or(name)
}

impl Sidebar {
    /// Sends each op of `ops` (its item and the move or rename) to `root` as one gesture;
    /// returns the ids sent with their items. The redo stack ends once the answers show that a
    /// new action changed something.
    pub(super) fn send_placing(
        &mut self,
        root: &Path,
        ops: Vec<(ItemPath, TreeOp)>,
        step: Step,
        cx: &mut Context<Self>,
    ) -> Vec<(u64, ItemPath)> {
        let mut sent = BTreeMap::new();
        let ids: Vec<(u64, ItemPath)> = self.workspace.update(cx, |w, cx| {
            (ops.into_iter())
                .filter_map(|(item, op)| {
                    let id = w.send(root, Command::Tree(op), cx)?;
                    let outcome = None;
                    sent.insert(
                        id,
                        Sent {
                            item: item.clone(),
                            outcome,
                        },
                    );
                    Some((id, item))
                })
                .collect()
        });
        if let (false, Some(generation)) = (sent.is_empty(), self.generation(root, cx)) {
            (self.gestures).push(Gesture {
                root: root.to_path_buf(),
                generation,
                step,
                sent,
                halfway: false,
            });
        }
        ids
    }

    // Notes each gesture command's answer: a move gives its new path; a refusal, or a move that
    // changed nothing, leaves nothing to undo.
    pub(super) fn record_gestures(
        &mut self,
        root: &Path,
        generation: u64,
        notices: &[Notice],
        cx: &mut Context<Self>,
    ) {
        for g in (self.gestures.iter_mut()).filter(|g| g.root == root && g.generation == generation)
        {
            for notice in notices {
                let Some(sent) = g.sent.get_mut(&notice.command) else {
                    continue;
                };
                match &notice.kind {
                    NoticeKind::Moved { to, .. } => sent.outcome = Some(Some(to.clone())),
                    NoticeKind::Unmoved(_) => sent.outcome = Some(None),
                    NoticeKind::Halfway(_) => g.halfway = true,
                    NoticeKind::Failed { .. } | NoticeKind::NotFound(_) | NoticeKind::Stale(_) => {
                        sent.outcome.get_or_insert(None);
                    }
                    _ => {}
                }
            }
        }
        self.finish_gestures(cx);
    }

    // A command answered with no notice kept its path: a reorder, or a rename that kept the
    // file name.
    pub(super) fn settle_gestures(
        &mut self,
        root: &Path,
        generation: u64,
        acked: u64,
        cx: &mut Context<Self>,
    ) {
        for g in (self.gestures.iter_mut()).filter(|g| g.root == root && g.generation == generation)
        {
            for (_, sent) in g.sent.range_mut(..=acked) {
                if sent.outcome.is_none() {
                    sent.outcome = Some(Some(sent.item.clone()));
                }
            }
        }
        self.finish_gestures(cx);
    }

    fn finish_gestures(&mut self, cx: &mut Context<Self>) {
        let (done, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.gestures)
            .into_iter()
            .partition(Gesture::finished);
        self.gestures = open;
        for g in done {
            let failed: Vec<u64> = (g.sent.iter())
                .filter(|(_, s)| s.outcome == Some(None))
                .map(|(id, _)| *id)
                .collect();
            self.forget_records(&g.root, g.generation, failed, cx);
            let items: Vec<Placed> = (g.sent.into_iter())
                .filter_map(|(command, s)| {
                    Some(Placed {
                        now: s.outcome??,
                        then: s.item,
                        command,
                    })
                })
                .collect();
            // A redo starts from the files as the last undo left them, so it goes when they differ.
            if g.step == Step::Forward && (g.halfway || !items.is_empty()) {
                self.clear_redo(cx);
            }
            if items.is_empty() {
                continue;
            }
            let step = TreeStep::Placed {
                root: g.root,
                generation: g.generation,
                items,
            };
            match g.step {
                Step::Undo => self.redo.push(step),
                Step::Forward | Step::Redo => self.push_history(step, cx),
            }
        }
    }

    // Keeps a step undoable, letting the oldest go past the cap. An evicted delete's tickets
    // are forgotten only by the instance that issued them. A delete whose undo was tried neither
    // counts nor goes: a refusal says it can be undone later.
    pub(super) fn push_history(&mut self, step: TreeStep, cx: &mut Context<Self>) {
        self.history.push(step);
        let counts =
            |s: &TreeStep| !matches!(s, TreeStep::Delete(d) if d.state != UndoState::Ready);
        while self.history.iter().filter(|s| counts(s)).count() > UNDO_DELETE_CAP {
            let Some(oldest) = self.history.iter().position(counts) else {
                return;
            };
            match self.history.remove(oldest) {
                TreeStep::Delete(old) => {
                    let tickets = old.trashed.iter().map(|(ticket, _)| *ticket).collect();
                    self.forget_tickets(&old.root, old.generation, tickets, cx);
                }
                TreeStep::Placed {
                    root,
                    generation,
                    items,
                } => self.forget_records(&root, generation, commands(&items), cx),
                TreeStep::Retrash { .. } => {}
            }
        }
    }

    /// Ends the redo stack, as a new action does, letting its records go.
    pub(super) fn clear_redo(&mut self, cx: &mut Context<Self>) {
        for step in std::mem::take(&mut self.redo) {
            if let TreeStep::Placed {
                root,
                generation,
                items,
            } = step
            {
                self.forget_records(&root, generation, commands(&items), cx);
            }
        }
    }

    // Tells the instance `generation` of `root` that no step needs these commands' records;
    // a closed instance took them with it.
    pub(super) fn forget_records(
        &mut self,
        root: &Path,
        generation: u64,
        commands: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        if commands.is_empty() || self.generation(root, cx) != Some(generation) {
            return;
        }
        let op = TreeOp::ForgetRecords { commands };
        self.workspace
            .update(cx, |w, cx| w.send(root, Command::Tree(op), cx));
    }

    /// Drops the undo steps of the instance `generation` of `root` that can no longer work now
    /// that `deleted` (command and item) are gone for good.
    pub(super) fn drop_gone_steps(
        &mut self,
        root: &Path,
        generation: u64,
        deleted: Vec<(u64, ItemPath)>,
        cx: &mut Context<Self>,
    ) {
        // Each step names paths as they were when it ran, so the walk goes from the newest step
        // back and carries the gone paths with it. `is_within` also holds for the path itself.
        let below = |path: &ItemPath, dir: &ItemPath| path != dir && is_within(path, dir);
        let mut gone = deleted;
        let (mut tickets, mut commands) = (Vec::new(), Vec::new());
        for step in self.history.iter_mut().rev() {
            if step.instance() != (root, generation) {
                continue;
            }
            match step {
                TreeStep::Delete(d) => {
                    let mut freed = Vec::new();
                    d.trashed.retain(|(ticket, item)| {
                        // The restore needs its folder; its own path being free again is fine.
                        let lost = gone.iter().any(|(_, g)| below(item, g));
                        if lost {
                            tickets.push(*ticket);
                        } else {
                            freed.push(item.clone());
                        }
                        !lost
                    });
                    // What was deleted at a path this step emptied came later, so older steps mean
                    // another item by it.
                    gone.retain(|(_, g)| !freed.iter().any(|f| is_within(g, f)));
                }
                TreeStep::Placed { items, .. } => {
                    let mut kept = Vec::new();
                    for p in std::mem::take(items).into_iter().rev() {
                        // A move sent after the delete is about what is there now.
                        let before = |by: &u64| p.command < *by;
                        let lost = (gone.iter()).any(|(by, g)| {
                            before(by) && (is_within(&p.now, g) || below(&p.then, g))
                        });
                        gone.retain_mut(|(by, g)| {
                            if !before(by) {
                                return true;
                            }
                            if let Some(earlier) = rebase(g, &p.now, &p.then) {
                                *g = earlier;
                                return true;
                            }
                            !is_within(g, &p.then)
                        });
                        if lost {
                            // Older steps know the item by where it was before this move.
                            gone.push((p.command, p.then));
                            commands.push(p.command);
                        } else {
                            kept.push(p);
                        }
                    }
                    kept.reverse();
                    *items = kept;
                }
                TreeStep::Retrash { .. } => {}
            }
        }
        self.history.retain(|s| match s {
            TreeStep::Delete(d) => !d.trashed.is_empty(),
            TreeStep::Placed { items, .. } => !items.is_empty(),
            TreeStep::Retrash { .. } => true,
        });
        self.forget_records(root, generation, commands, cx);
        self.forget_tickets(root, generation, tickets, cx);
    }

    // Lets the instance `generation` of `root` forget trashed items no step restores any more.
    fn forget_tickets(
        &mut self,
        root: &Path,
        generation: u64,
        tickets: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.generation(root, cx) != Some(generation) {
            return;
        }
        self.workspace.update(cx, |w, cx| {
            for ticket in tickets {
                w.send(root, Command::Tree(TreeOp::ForgetTrash { ticket }), cx);
            }
        });
    }

    // Drops the steps of collection instances that closed or stopped.
    pub(super) fn retain_open_steps(&mut self, cx: &App) {
        let ws = self.workspace.read(cx);
        self.history.retain(|s| can_apply(ws, s.instance(), cx));
        self.redo.retain(|s| can_apply(ws, s.instance(), cx));
    }

    // Also drops the batches and gestures of instances that closed or stopped. They are never
    // answered, so they would hold Ctrl+Z in every collection.
    pub(super) fn drop_lost(&mut self, cx: &App) {
        self.retain_open_steps(cx);
        let ws = self.workspace.read(cx);
        self.batches
            .retain(|b| can_apply(ws, (b.root(), b.generation()), cx));
        self.gestures
            .retain(|g| can_apply(ws, (&g.root, g.generation), cx));
    }

    /// A finished restore came from an undo, so a redo deletes its items again. An undo restores
    /// the last deleted first; the redo keeps the order of the delete.
    pub(super) fn note_restored(&mut self, batch: &Batch) {
        let mut items = batch.restored();
        items.reverse();
        if !items.is_empty() {
            self.redo.push(TreeStep::Retrash {
                root: batch.root().to_path_buf(),
                generation: batch.generation(),
                items,
            });
        }
    }

    // The step the next undo is about. A refused delete with nothing free yet is passed over, and
    // so is every older step that names a path it waits for: undone first, such a step would
    // fail, or leave the delete without its place. With no other step left it is the newest
    // refused delete, whose undo then says again what is in the way.
    pub(super) fn next_undo(&self) -> Option<usize> {
        let mut held: Vec<((&Path, u64), ItemPath)> = Vec::new();
        let mut waiting = None;
        for (ix, step) in self.history.iter().enumerate().rev() {
            // Its answer is still to come, and `undo_newest` waits for it where that matters.
            if step.is_restoring() {
                continue;
            }
            let instance = step.instance();
            let mut paths = step.paths();
            if let Some(blockers) = step.blockers() {
                waiting = waiting.or(Some(ix));
                paths.extend(blockers);
            } else if !(held.iter())
                .any(|(of, path)| *of == instance && paths.iter().any(|p| meet(p, path)))
            {
                return Some(ix);
            }
            held.extend(paths.into_iter().map(|path| (instance, path)));
        }
        waiting
    }

    /// Sends one restore per trashed item of the delete at `ix` and tracks them as a batch, so an
    /// undo is reported by one toast. The step keeps its place until `settle_undo`. A refused one
    /// sends only what can go back by now; with nothing to send, an undo that was `clicked` spent
    /// its button and gets a new one, while a key gets only the error.
    pub(super) fn restore_step(
        &mut self,
        ix: usize,
        clicked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(TreeStep::Delete(d)) = self.history.get(ix) else {
            return;
        };
        // Tickets belong to the instance that trashed them, so a reopened collection gets nothing.
        if d.state == UndoState::Restoring || self.generation(&d.root, cx) != Some(d.generation) {
            return;
        }
        let (entry, root, generation) = (d.id, d.root.clone(), d.generation);
        let refused = d.state == UndoState::Refused;
        let (mut free, mut blocked) = (Vec::new(), Vec::new());
        // Last deleted goes first, so each restore finds its siblings numbered as that delete
        // left them.
        for (ticket, item) in d.trashed.iter().rev().cloned() {
            let blocker = refused.then(|| restore_blocker(&root, &item)).flatten();
            match blocker {
                Some(blocker) => {
                    let why = not_restored_why(&root, &item, &blocker);
                    blocked.push((item, why));
                }
                None => free.push((ticket, item)),
            }
        }
        let mut tickets = BTreeSet::new();
        let sent: Vec<(u64, ItemPath)> = self.workspace.update(cx, |w, cx| {
            (free.into_iter())
                .filter_map(|(ticket, item)| {
                    let op = TreeOp::Restore { ticket };
                    let command = w.send(&root, Command::Tree(op), cx)?;
                    tickets.insert(ticket);
                    Some((command, item))
                })
                .collect()
        });
        let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
        let batch = Batch::new(Verb::Restore, root.clone(), generation, sent)
            .with_unsent(blocked)
            .undoing(entry, tickets);
        if ids.is_empty() {
            // The log keeps few buttons, and a key held down would push all others out.
            if clicked {
                self.show_summary(&batch, window, cx);
            } else if let Some((kind, text)) = batch.summary() {
                window.push_toast(ui::kind_toast(kind, text), cx);
            }
            return;
        }
        if let Some(TreeStep::Delete(d)) = self.history.get_mut(ix) {
            d.state = UndoState::Restoring;
        }
        window.remove_notification1::<UndoToast>(toast_key(entry), cx);
        self.workspace.update(cx, |w, _| w.track_batch(&root, &ids));
        self.batches.push(batch);
    }

    /// Ends the undo a finished restore was for. What had something in its way stays undoable,
    /// at its old place among the steps.
    pub(super) fn settle_undo(&mut self, batch: &Batch) {
        let Some((id, used)) = batch.undoes() else {
            return;
        };
        self.history.retain_mut(|step| match step {
            TreeStep::Delete(d) if d.id == id => {
                d.trashed.retain(|(ticket, _)| !used.contains(ticket));
                d.state = UndoState::Refused;
                !d.trashed.is_empty()
            }
            _ => true,
        });
    }

    /// Ctrl+Shift+Z in the tree: redoes the newest step Ctrl+Z took back; with none it does
    /// nothing. A delete that would lose unsaved edits asks first.
    pub fn redo_in_tree(&mut self, _: &RedoInTree, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_lost(cx);
        if !self.gestures.is_empty() {
            return;
        }
        if self.ask_before_retrash(window, cx) {
            return;
        }
        match self.redo.pop() {
            Some(TreeStep::Placed {
                root,
                generation,
                items,
            }) => {
                let done = commands(&items);
                self.put_back(&root, generation, items, Step::Redo, window, cx);
                self.forget_records(&root, generation, done, cx);
            }
            Some(TreeStep::Retrash { root, items, .. }) => {
                self.send_deletes(&root, items, true, window, cx);
            }
            Some(TreeStep::Delete(_)) | None => {}
        }
    }

    // Asks when the newest redo step is a delete that would lose unsaved edits, and says whether
    // it did. The step stays until a yes, which counts only while that step is still the newest.
    fn ask_before_retrash(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(TreeStep::Retrash {
            root,
            generation,
            items,
        }) = self.redo.last()
        else {
            return false;
        };
        if !self.loses_edits(root, items, cx) {
            return false;
        }
        let Some(snapshot) = self.workspace.read(cx).snapshot(root, cx) else {
            return false;
        };
        let (root, generation, items) = (root.clone(), *generation, items.clone());
        let ask = redo_delete_ask(&items, &snapshot.content.rows);
        let answer = crate::confirm::ask(ask, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(1) {
                this.update_in(cx, |s, window, cx| {
                    s.drop_lost(cx);
                    let newest = s.redo.last().is_some_and(|step| {
                        matches!(step, TreeStep::Retrash { items: i, .. } if *i == items)
                            && step.instance() == (root.as_path(), generation)
                    });
                    if newest {
                        s.redo.pop();
                        s.send_deletes(&root, items, true, window, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
        true
    }

    // Puts each item back where it was, last sent first, so each command's record of names and
    // seqs meets the tree as that command found it. When one item is gone, changed on disk, or
    // would land on a path a file now holds, it says so and sends nothing.
    pub(super) fn put_back(
        &mut self,
        root: &Path,
        generation: u64,
        items: Vec<Placed>,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generation(root, cx) != Some(generation) {
            return;
        }
        let Some(snap) = self.workspace.read(cx).snapshot(root, cx) else {
            return;
        };
        let row = |p: &ItemPath| snap.content.rows.iter().find(|r| r.path == *p);
        let blocked = items.iter().find_map(|p| match row(&p.now) {
            _ if !p.now.to_path(root).exists() => {
                Some(format!("\"{}\" is no longer there", bare(&p.now)))
            }
            Some(r) if r.disk == DiskState::Present => (p.then != p.now
                && p.then.to_path(root).exists())
            .then(|| format!("\"{}\" already exists", bare(&p.then))),
            _ => Some(format!("\"{}\" changed on disk", bare(&p.now))),
        });
        if let Some(why) = blocked {
            let verb = if step == Step::Undo { "undo" } else { "redo" };
            let text = format!("Could not {verb}: {why}.");
            window.push_toast(ui::kind_toast(ToastKind::Error, text), cx);
            return;
        }
        let ops: Vec<(ItemPath, TreeOp)> = (items.into_iter().rev())
            .map(|p| {
                let op = TreeOp::Place {
                    item: p.now.clone(),
                    to: p.then,
                    before: p.command,
                };
                (p.now, op)
            })
            .collect();
        let sent = self.send_placing(root, ops, step, cx);
        // Several items report once, as the gesture that moved them did.
        if sent.len() > 1 {
            let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
            self.workspace.update(cx, |w, _| w.track_batch(root, &ids));
            (self.batches).push(Batch::new(Verb::Move, root.to_path_buf(), generation, sent));
        }
    }

    /// Whether the tree has a step to undo: a delete still landing, or a finished step of a
    /// collection instance that can still undo it.
    pub fn can_undo_in_tree(&self, cx: &App) -> bool {
        let ws = self.workspace.read(cx);
        (self.batches.iter())
            .any(|b| b.awaits_undo() && can_apply(ws, (b.root(), b.generation()), cx))
            || (self.history.iter()).any(|s| !s.is_restoring() && can_apply(ws, s.instance(), cx))
    }

    /// Whether the tree has a step Ctrl+Z took back that a redo can apply again.
    pub fn can_redo_in_tree(&self, cx: &App) -> bool {
        let ws = self.workspace.read(cx);
        self.redo.iter().any(|s| can_apply(ws, s.instance(), cx))
    }
}
