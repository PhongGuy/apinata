//! Offers to delete for good what the trash can never hold, the only way the app gets there.

use std::path::{Path, PathBuf};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{Context, Window};

use super::Sidebar;
use super::batch::{Batch, Refusal, Verb, delete_for_good_ask};
use crate::command::{Command, Target, TreeOp};
use crate::stale::is_within;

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
        let ask = delete_for_good_ask(&refused, self.loses_edits(&root, &refused, cx));
        let answer = crate::confirm::ask(ask, window, cx);
        self.offering = true;
        cx.spawn(async move |this, cx| {
            // Only a click on the red button answers 1; a dialog that goes away answers nothing.
            let agreed = answer.recv().await == Ok(1);
            this.update(cx, |s, cx| {
                s.offering = false;
                if agreed {
                    s.send_for_good(root, generation, refused, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    // Whether any of `refused` holds unsaved edits: a never saved request's, which only `requests`
    // lists, or ones held back from a changed file, only in `stale`. Never read from the tree,
    // where a filter hides rows.
    fn loses_edits(&self, root: &Path, refused: &[Refusal], cx: &Context<Self>) -> bool {
        let Some(snapshot) = self.workspace.read(cx).snapshot(root, cx) else {
            return false;
        };
        let content = &snapshot.content;
        let rows = content.rows.iter().filter(|r| r.dirty).map(|r| &r.path);
        let requests = (content.requests.iter()).filter(|(_, v)| v.dirty);
        let held = snapshot.stale.keys().filter_map(|target| match target {
            Target::Request(path) | Target::Folder(path) => Some(path),
            Target::Collection | Target::Environment(_) => None,
        });
        rows.chain(requests.map(|(path, _)| path))
            .chain(held)
            .any(|path| refused.iter().any(|r| is_within(path, &r.item)))
    }

    // Deletes what the user agreed to, only in the instance they were asked about. The batch is
    // tracked before anything else can run, so its notices are reported once.
    fn send_for_good(
        &mut self,
        root: PathBuf,
        generation: u64,
        agreed: Vec<Refusal>,
        cx: &mut Context<Self>,
    ) {
        if self.generation(&root, cx) != Some(generation) {
            return;
        }
        self.clear_redo(cx);
        let sent = self.workspace.update(cx, |w, cx| {
            let mut sent = Vec::new();
            for Refusal { item, folder, .. } in agreed {
                let op = TreeOp::DeleteForGood {
                    item: item.clone(),
                    folder,
                };
                if let Some(id) = w.send(&root, Command::Tree(op), cx) {
                    sent.push((id, item));
                }
            }
            let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
            w.track_batch(&root, &ids);
            sent
        });
        if !sent.is_empty() {
            self.push_batch(Batch::new(Verb::Delete, root, generation, sent).for_good());
        }
    }
}
