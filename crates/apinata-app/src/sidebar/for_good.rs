//! Offers to delete for good what the trash can never hold, the only way the app gets there.

use std::path::{Path, PathBuf};

use apinata_core::ItemPath;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Context, Window};

use super::Sidebar;
use super::batch::{Batch, Refusal, Verb, delete_for_good_ask};
use crate::command::{Command, Target, TreeOp};
use crate::stale::is_within;
use crate::ui::{self, PushToast as _};
use crate::workspace::Workspace;

impl Sidebar {
    /// Asks about the items of `batch` the trash can never hold, unless a Ctrl+Z claimed the
    /// batch, a dialog is open or an offer is waiting; then they stay in the batch as failures.
    pub(super) fn offer_for_good(
        &mut self,
        batch: &mut Batch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A dialog opens only at the end of the effect cycle, so `offering` covers the one just
        // asked for, which the window does not know of yet.
        if batch.undo_owed() || self.offering || window.has_active_dialog(cx) {
            return;
        }
        let refused = batch.take_refused();
        if refused.is_empty() {
            return;
        }
        let (root, generation) = (batch.root().to_path_buf(), batch.generation());
        let items: Vec<ItemPath> = refused.iter().map(|r| r.item.clone()).collect();
        let ask = delete_for_good_ask(&refused, self.loses_edits(&root, &items, cx));
        let answer = crate::confirm::ask(ask, window, cx);
        self.offering = true;
        cx.spawn_in(window, async move |this, cx| {
            // Only a click on the red button answers 1; a dialog that goes away answers nothing.
            let agreed = answer.recv().await == Ok(1);
            this.update_in(cx, |s, window, cx| {
                s.offering = false;
                if agreed {
                    s.send_for_good(root, generation, refused, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether unsaved edits at or under any of `items` would go with them: a never saved
    /// request's, which only `requests` lists, ones held back from a changed file, only in `stale`,
    /// a typed secret, only in `secrets_unsaved` when its reference kept its name, text still in a
    /// box, only in `typing`, or ones no snapshot has yet. Never read from the tree, where a filter
    /// hides rows.
    pub(super) fn loses_edits(&self, root: &Path, items: &[ItemPath], cx: &App) -> bool {
        let workspace = self.workspace.read(cx);
        let Some(snapshot) = workspace.snapshot(root, cx) else {
            return false;
        };
        let content = &snapshot.content;
        let rows = content.rows.iter().filter(|r| r.dirty).map(|r| &r.path);
        let requests = (content.requests.iter()).filter(|(_, v)| v.dirty);
        let in_flight = workspace.targets_in_flight(root, cx);
        let unseen = (snapshot.stale.keys())
            .chain(snapshot.secrets_unsaved.iter())
            .chain(snapshot.typing.iter())
            .chain(&in_flight)
            .filter_map(|target| match target {
                Target::Request(path) | Target::Folder(path) => Some(path),
                Target::Collection | Target::Environment(_) => None,
            });
        rows.chain(requests.map(|(path, _)| path))
            .chain(unseen)
            .any(|path| items.iter().any(|item| is_within(path, item)))
    }

    // Deletes what the user agreed to, only in the instance they were asked about, and reports
    // what could not be sent. The batch is tracked before anything else can run, so its notices
    // are reported once.
    fn send_for_good(
        &mut self,
        root: PathBuf,
        generation: u64,
        agreed: Vec<Refusal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generation(&root, cx) != Some(generation) {
            return;
        }
        let (sent, unsent) = self.workspace.update(cx, |w, cx| {
            let (mut sent, mut unsent) = (Vec::new(), Vec::new());
            // A stopped collection takes commands but never answers them.
            let stopped = is_stopped(w, &root, cx);
            for Refusal { item, folder, .. } in agreed {
                let op = TreeOp::DeleteForGood {
                    item: item.clone(),
                    folder,
                };
                let id = (!stopped).then(|| w.send(&root, Command::Tree(op), cx));
                match id.flatten() {
                    Some(id) => sent.push((id, item)),
                    None => unsent.push((item, why_unsent(w, &root, cx).to_owned())),
                }
            }
            let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
            w.track_batch(&root, &ids);
            (sent, unsent)
        });
        if !sent.is_empty() {
            self.clear_redo(cx);
        }
        let batch = Batch::new(Verb::Delete, root, generation, sent)
            .for_good()
            .with_unsent(unsent);
        self.track_or_tell(batch, window, cx);
    }

    // Waits for the answers `batch` is owed, or reports it now when nothing of it was sent.
    pub(super) fn track_or_tell(
        &mut self,
        batch: Batch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !batch.is_finished() {
            self.push_batch(batch);
        } else if let Some((kind, summary)) = batch.summary() {
            window.push_toast(ui::kind_toast(kind, summary), cx);
        }
    }
}

pub(super) fn is_stopped(ws: &Workspace, root: &Path, cx: &App) -> bool {
    (ws.collections().iter()).any(|c| c.root() == root && c.stopped(cx))
}

// Why the open collection at `root` took no change; `Workspace::send` refuses only when it is
// held for a switch or pull, or read-only.
pub(super) fn why_unsent(ws: &Workspace, root: &Path, cx: &App) -> &'static str {
    if is_stopped(ws, root, cx) {
        "the collection stopped after an internal error"
    } else if ws.is_switching(root) {
        "a branch switch or pull is running"
    } else {
        "you can only read this collection"
    }
}
