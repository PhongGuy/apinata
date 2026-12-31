//! The team sync dialog: what stands in the way of a team collection's sync, line by line, with
//! the action that clears it, then one row per clash with its answers, then one row per stored
//! secret a pulled rename left behind. It keeps no state of its own; it renders the workspace's
//! live status and redraws whenever the workspace notifies.

use crate::ui::PushToast as _;
use crate::ui::SolidRing as _;
use std::path::{Path, PathBuf};

use apinata_core::team::{Block, ConflictCopies, TeamState, TeamStore, TeamSync};
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Entity, Global, SharedString, Subscription, TestSupportExt,
    WeakEntity, Window, div,
};

use crate::app::AppState;
use crate::sidebar::batch::single_delete_ask;
use crate::style::{SPACE_2, TEXT_SMALL};
use crate::team_renames::row_text;
use crate::team_text::{flags_whole, problem_lines};
use crate::ui::dialog_footer;
use crate::workspace::{Clash, ClashAnswer, ClashKind, Workspace};

/// The share of a titled dialog body's room the lines and clashes may take before they scroll,
/// leaving the rest for the footer.
pub const OUTPUT_SHARE: f32 = 0.6;

/// The open dialog for one team collection.
pub struct SyncView {
    workspace: Entity<Workspace>,
    root: PathBuf,
    _watch: Subscription,
}

// The most recently opened dialog; it lapses once the dialog lets go of it.
struct OpenView(WeakEntity<SyncView>);
impl Global for OpenView {}

/// Settles the clash at `rel` of the team collection at `root`, toasting why when it cannot.
/// Without a trash, Delete again asks first, and only a yes deletes the file for good.
pub(crate) fn settle(
    workspace: &Entity<Workspace>,
    root: &Path,
    rel: &str,
    answer: ClashAnswer,
    window: &mut Window,
    cx: &mut App,
) {
    let permanent = answer == ClashAnswer::DeleteAgain && !workspace.read(cx).trash_available();
    let asked = permanent.then(|| {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        crate::confirm::ask(single_delete_ask(name, false, true, false), window, cx)
    });
    let (workspace, root, rel) = (workspace.clone(), root.to_path_buf(), rel.to_owned());
    window
        .spawn(cx, async move |cx| {
            let answer = match asked {
                // Cancel, Escape and a closed window all leave the clash as it is.
                Some(reply) => {
                    if reply.recv().await != Ok(1) {
                        return;
                    }
                    ClashAnswer::DeleteWithoutTrash
                }
                None => answer,
            };
            let settled = cx.update(|_, cx| {
                workspace.update(cx, |w, cx| w.settle_clash(&root, &rel, answer, cx))
            });
            let Ok(settled) = settled else { return };
            let Err(e) = settled.await else { return };
            let text = format!("Could not settle {rel}: {e}");
            cx.update(|window, cx| window.push_toast(crate::ui::error_toast(text), cx))
                .ok();
        })
        .detach();
}

/// The open sync dialog, for tests and the pilot; None when none is open.
pub fn current(cx: &App) -> Option<Entity<SyncView>> {
    cx.try_global::<OpenView>().and_then(|v| v.0.upgrade())
}

/// Opens the dialog over `window` for the team collection at `root`.
pub fn open(
    workspace: &Entity<Workspace>,
    root: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SyncView> {
    let workspace = workspace.clone();
    let view = cx.new(|cx| SyncView {
        _watch: cx.observe(&workspace, |_, _, cx| cx.notify()),
        workspace,
        root,
    });
    cx.set_global(OpenView(view.downgrade()));
    let body = view.clone();
    crate::ui::open_dialog(window, cx, move |dialog, window, _| {
        crate::dialog_frame::place(dialog, window)
            .title("Team sync")
            .close_button(false)
            .child(body.clone())
    });
    view
}

impl SyncView {
    /// The collection the dialog is about.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The problem lines of the collection's live status; empty once its loop is gone.
    pub fn lines(&self, cx: &App) -> Vec<String> {
        let workspace = self.workspace.read(cx);
        (workspace.team_status(&self.root))
            .map(|status| {
                let clashes = workspace.team_clashes(&self.root).len();
                let renames =
                    (workspace.team_renames(&self.root)).map_or(0, |r| r.open_rows().len());
                problem_lines(&status, clashes, renames)
            })
            .unwrap_or_default()
    }

    /// The text of each open secret rename row, in order.
    pub fn rename_lines(&self, cx: &App) -> Vec<String> {
        (self.workspace.read(cx).team_renames(&self.root))
            .map(|rows| {
                rows.open_rows()
                    .into_iter()
                    .map(|r| row_text(r, 0))
                    .collect()
            })
            .unwrap_or_default()
    }

    // Swaps this dialog for the join dialog, prefilled with the server and user the
    // collection is bound to; nothing when the binding is gone.
    fn sign_in_again(&self, window: &mut Window, cx: &mut App) {
        let Some(file) = cx.try_global::<AppState>().map(|s| s.team.clone()) else {
            return;
        };
        let Some(binding) =
            (TeamStore::load(&file).ok()).and_then(|store| store.binding_at(&self.root).cloned())
        else {
            return;
        };
        window.close_dialog(cx);
        crate::team_join::open_for(
            &self.workspace,
            &binding.server,
            &binding.username,
            window,
            cx,
        );
    }

    // Opens Compare for a clashing copy: the file now against the copy. The file reads as empty
    // when missing or when it is not a regular file reached without a symlink, so a teammate's
    // link to a device or a huge file is never followed.
    fn compare(&self, rel: &str, window: &mut Window, cx: &mut App) {
        let Some(dir) = self.workspace.read(cx).team_copies(&self.root) else {
            return;
        };
        let lossy = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        let file = self.root.join(rel);
        let regular = crate::workspace::refuse_symlinks(&self.root, rel).is_ok()
            && std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file());
        let disk = (regular.then(|| std::fs::read(&file).ok()).flatten())
            .map(lossy)
            .unwrap_or_default();
        let mine = match ConflictCopies::new(dir.to_path_buf()).read(rel) {
            Ok(bytes) => lossy(bytes),
            Err(e) => {
                let note = format!("Could not read your saved side of {rel}: {e}");
                return window.push_toast(crate::ui::error_toast(note), cx);
            }
        };
        let (workspace, root) = (self.workspace.clone(), self.root.clone());
        crate::compare_dialog::open_copy(workspace, root, rel.to_owned(), disk, mine, window, cx);
    }

    // One clash row: its path, then its answers. A read-only folder only keeps theirs, since
    // settling any other way writes.
    fn clash_row(
        &self,
        ix: usize,
        clash: Clash,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Kept by place, outside the row's own id, so the keyboard goes on to the next row when
        // this one is settled.
        let mut focus = |id: &'static str, cx: &mut App| {
            (window.use_keyed_state((id, ix), cx, |_, cx| cx.focus_handle()))
                .read(cx)
                .clone()
        };
        let mut answer = |id: &'static str, label: &'static str, answer: ClashAnswer| {
            let rel = clash.rel.clone();
            Button::new((id, ix))
                .track_focus(&focus(id, cx))
                .solid_ring(cx)
                .label(label)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // The next row moves up under the pointer, so the second half of a double
                    // click must not settle it too.
                    if event.click_count() > 1 {
                        return;
                    }
                    settle(&this.workspace, &this.root, &rel, answer, window, cx)
                }))
        };
        let writes = match clash.kind {
            ClashKind::Copy => ("team-use-mine", "Use mine", ClashAnswer::UseMine),
            ClashKind::DeletedLocally => (
                "team-delete-again",
                "Delete again",
                ClashAnswer::DeleteAgain,
            ),
        };
        let writing = (!read_only).then(|| answer(writes.0, writes.1, writes.2));
        let keep = answer("team-keep-theirs", "Keep theirs", ClashAnswer::KeepTheirs);
        let compare = (clash.kind == ClashKind::Copy).then(|| {
            let rel = clash.rel.clone();
            Button::new(("team-compare", ix))
                .track_focus(&focus("team-compare", cx))
                .solid_ring(cx)
                .label("Compare")
                .on_click(cx.listener(move |this, _, window, cx| this.compare(&rel, window, cx)))
        });
        let row = h_flex()
            .id(("team-clash", ix))
            .test_support()
            .aria_label(clash.rel.clone())
            .gap(SPACE_2)
            .child(div().flex_1().child(clash.rel.clone()))
            .children(compare)
            .children(writing)
            .child(keep);
        // Named after the clash, so a press begun on one row never ends on the row that took its
        // place.
        div()
            .id(SharedString::from(format!(
                "team-clash-{:?}-{}",
                clash.kind, clash.rel
            )))
            .w_full()
            .child(row)
            .into_any_element()
    }

    // Runs `act` on the collection's sync loop, if it still has one.
    fn with_sync(&self, cx: &App, act: impl FnOnce(&TeamSync)) {
        if let Some(sync) = self.workspace.read(cx).team_sync(&self.root) {
            act(&sync);
        }
    }
}

impl Render for SyncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = (self.workspace.read(cx).team_status(&self.root)).map(|s| s.state);
        // Retry is the fix for a refusal the user can correct here; Discard unblocks pulls in a
        // read-only folder held back by outside edits; a lapsed session needs a new sign-in; a
        // workspace that is gone may have a new one in the list.
        let retry = matches!(
            state,
            Some(TeamState::Blocked(
                Block::Refused { .. }
                    | Block::Hook { .. }
                    | Block::Held { .. }
                    | Block::InTheWay { .. }
                    | Block::NotRemoved { .. }
                    | Block::NotWritten { .. }
                    | Block::Failed { .. }
            ))
        )
        .then(|| {
            Button::new("team-retry")
                .solid_ring(cx)
                .label("Retry")
                .on_click(cx.listener(|this, _, _, cx| this.with_sync(cx, TeamSync::retry)))
        });
        // The file must be moved, deleted or set free by hand, so the dialog leads to the
        // collection's folder.
        let show_files = matches!(
            state,
            Some(TeamState::Blocked(
                Block::InTheWay { .. } | Block::NotRemoved { .. } | Block::NotWritten { .. }
            ))
        )
        .then(|| {
            Button::new("team-show-files")
                .solid_ring(cx)
                .label(crate::commands::label("request.show_in_file_manager"))
                .on_click(cx.listener(|this, _, window, cx| {
                    crate::open_external::show_in_file_manager(&this.root, window, cx)
                }))
        });
        let discard = matches!(state, Some(TeamState::ReadOnly { paused: true })).then(|| {
            Button::new("team-discard")
                .solid_ring(cx)
                .label("Discard")
                .on_click(cx.listener(|this, _, _, cx| this.with_sync(cx, TeamSync::discard)))
        });
        let sign_in = matches!(state, Some(TeamState::Blocked(Block::SignedOut))).then(|| {
            Button::new("team-sign-in-again")
                .solid_ring(cx)
                .label("Sign in again")
                .on_click(cx.listener(|this, _, window, cx| this.sign_in_again(window, cx)))
        });
        let workspaces = matches!(state, Some(TeamState::Blocked(Block::Gone))).then(|| {
            Button::new("team-open-workspaces")
                .solid_ring(cx)
                .label(crate::commands::label("collection.team_workspaces"))
                .on_click(cx.listener(|this, _, window, cx| {
                    window.close_dialog(cx);
                    crate::team_workspaces::open(&this.workspace, window, cx);
                }))
        });
        // A hook's output or git's message follows its heading line in a mono font.
        let output_at = matches!(
            state,
            Some(TeamState::Blocked(
                Block::Hook { .. } | Block::Failed { .. }
            ))
        )
        .then_some(1);
        let mono = cx.theme().mono_font_family.clone();
        let lines = self.lines(cx).into_iter().enumerate().map(|(ix, line)| {
            let drawn = flags_whole(&line);
            div()
                .id(("team-line", ix))
                .test_support()
                .aria_label(line.clone())
                .when(output_at == Some(ix), |el| {
                    el.font_family(mono.clone()).text_size(TEXT_SMALL)
                })
                .child(drawn.clone().test_text(drawn))
        });
        let (clashes, read_only) = {
            let w = self.workspace.read(cx);
            (w.team_clashes(&self.root), w.is_team_read_only(&self.root))
        };
        let clashes: Vec<_> = (clashes.into_iter().enumerate())
            .map(|(ix, clash)| self.clash_row(ix, clash, read_only, window, cx))
            .collect();
        let renames = crate::renames_dialog::rename_rows(&self.workspace, &self.root, cx);
        let failed = crate::renames_dialog::failed_line(&self.workspace, &self.root, cx);
        let move_all = crate::renames_dialog::move_all(&self.workspace, &self.root, cx);
        // Long output and many clashes scroll inside the lines, so the footer with its fix stays
        // in the window.
        let cap = crate::dialog_frame::titled_body_room(window) * OUTPUT_SHARE;
        let close = Button::new("team-sync-close")
            .solid_ring(cx)
            .label("Close")
            .on_click(|_, window, cx| window.close_dialog(cx));
        // The fix is the primary button when there is one, then Move all; otherwise Close is.
        let footer = match (retry.or(discard).or(sign_in).or(workspaces), move_all) {
            (Some(fix), move_all) => {
                let others = show_files.into_iter().chain(move_all);
                dialog_footer(Some(close), others, fix.primary())
            }
            (None, Some(move_all)) => dialog_footer(Some(close), [], move_all.primary()),
            (None, None) => dialog_footer(None, [], close.primary()),
        };
        v_flex()
            .id("team-sync-dialog")
            .test_support()
            .gap(SPACE_2)
            .child(
                v_flex()
                    .id("team-lines")
                    .test_support()
                    .gap(SPACE_2)
                    .max_h(cap)
                    .overflow_y_scroll()
                    .children(lines)
                    .children(clashes)
                    .children(renames)
                    .children(failed),
            )
            .child(footer)
    }
}
