//! The branch dialog: lists a collection's branches, fetches and switches to one, makes a new
//! one from the current branch, and pulls or pushes the current one.
//! The model is `branch_picker`; this is the view over it.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::LockButton as _;
use crate::ui::SolidRing as _;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, Global, KeyDownEvent, Subscription, TestSupportExt, WeakEntity,
    Window, div,
};

use crate::branch_picker::{Activity, BranchPicker, Notice, PickerEvent, matches_filter};
use crate::changes_dialog;
use crate::confirm::{self, Ask, Choice};
use crate::style::{ROW_HEIGHT, SPACE_1, SPACE_2};
use crate::ui::{self, RingRoom as _, RingSides};
use crate::workspace::Workspace;

const EMPTY: &str = "No branches yet. Fetch to look for them.";

/// Why Fetch, Pull and Push are locked in a repository without a remote.
pub const NO_REMOTE: &str = "No remote configured";

/// What the list shows when the filter hides every branch.
pub const NO_MATCH: &str = "No branch matches the filter";

/// A list longer than this many branches gets a filter field.
pub const FILTER_AFTER: usize = 8;

/// What the delete prompt says under its question.
pub const DELETE_DETAIL: &str = "You can restore it from this dialog right after.";

// Which rows the All / Local / Remote choice shows: a local row has a local branch, a remote
// row a remote branch, tracked or not, so a tracking branch is both.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    All,
    Local,
    Remote,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::All, Kind::Local, Kind::Remote];

    fn shows(self, b: &apinata_core::Branch) -> bool {
        match self {
            Kind::All => true,
            Kind::Local => b.local.is_some(),
            Kind::Remote => b.upstream.is_some(),
        }
    }
}

// The dialog's body: it owns the model, so closing the dialog drops the model and cancels a fetch.
struct BranchView {
    picker: Entity<BranchPicker>,
    workspace: Entity<Workspace>,
    filter: Entity<InputState>,
    new_name: Entity<InputState>,
    // Whether the new-branch name field is showing.
    naming: bool,
    // The All / Local / Remote choice.
    kind: Kind,
    _subscriptions: Vec<Subscription>,
}

// The most recently opened dialog's model; it lapses once the dialog lets go of it.
struct OpenPicker(WeakEntity<BranchPicker>);
impl Global for OpenPicker {}

/// The open dialog's model, for tests and the pilot; None when no dialog is open.
pub fn current(cx: &App) -> Option<Entity<BranchPicker>> {
    cx.try_global::<OpenPicker>().and_then(|p| p.0.upgrade())
}

/// Opens the branch dialog of the repository at `root` over `window`.
pub fn open(
    workspace: &Entity<Workspace>,
    root: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Entity<BranchPicker> {
    let picker = cx.new(|cx| BranchPicker::new(workspace.clone(), root, cx));
    cx.set_global(OpenPicker(picker.downgrade()));
    let view = cx.new(|cx| {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches"));
        let new_name = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Branch name"));
        let subscriptions = vec![
            // A switch that landed, or closed the collection, ends the dialog's job; an unmerged
            // branch asks once more before it is forced.
            cx.subscribe_in(
                &picker,
                window,
                |this: &mut BranchView, _, e: &PickerEvent, window, cx| match e {
                    PickerEvent::Unmerged { branch, tip } => {
                        this.ask_force(branch.clone(), tip.clone(), window, cx)
                    }
                    _ => window.close_dialog(cx),
                },
            ),
            cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(
                &new_name,
                |this: &mut BranchView, _, e: &InputEvent, cx| match e {
                    InputEvent::PressEnter { .. } => this.create(cx),
                    _ => cx.notify(),
                },
            ),
        ];
        BranchView {
            picker: picker.clone(),
            workspace: workspace.clone(),
            filter,
            new_name,
            naming: false,
            kind: Kind::All,
            _subscriptions: subscriptions,
        }
    });
    let guard = picker.clone();
    crate::ui::open_dialog(window, cx, move |dialog, window, _| {
        let guard = guard.clone();
        crate::dialog_frame::place(dialog, window)
            .title("Switch branch")
            .close_button(false)
            // Escape waits out a running switch or pull: closing then would lose its result.
            .on_cancel(move |_, _, cx| {
                !matches!(
                    guard.read(cx).activity(),
                    Activity::Switching | Activity::Pulling
                )
            })
            // Enter acts on the focused row or button only, never confirms the list away.
            .on_ok(|_, _, _| false)
            .child(view.clone())
    });
    picker
}

impl BranchView {
    fn open_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.picker.read(cx).root().to_owned();
        window.close_dialog(cx);
        changes_dialog::open_changes(&self.workspace, &root, None, window, cx);
    }

    // The typed name, trimmed; None while it is blank.
    fn typed_name(&self, cx: &App) -> Option<String> {
        let name = self.new_name.read(cx).value().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    // Asks before deleting local branch `name`; Delete runs the safe delete.
    fn ask_delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let ask = confirm::delete_ask(format!("Delete branch {name}?"), Some(DELETE_DETAIL));
        let answer = confirm::ask(ask, window, cx);
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(1) {
                let _ = this.update(cx, |this, cx| {
                    this.picker.update(cx, |p, cx| p.delete(name, None, cx))
                });
            }
        })
        .detach();
    }

    // The branch holds commits on no other branch: losing them needs a second yes, given for
    // the commit `tip` git reported, with Cancel the default.
    fn ask_force(
        &mut self,
        name: String,
        tip: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = confirm::ask(force_ask(&name), window, cx);
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(1) {
                let _ = this.update(cx, |this, cx| {
                    this.picker
                        .update(cx, |p, cx| p.delete(name, Some(tip), cx))
                });
            }
        })
        .detach();
    }

    // The field stays open, so a refused name can be fixed in place.
    fn create(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = self.typed_name(cx) {
            self.picker.update(cx, |p, cx| p.create(name, cx));
        }
    }
}

impl Render for BranchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self.picker.read(cx);
        let activity = picker.activity();
        // While anything runs the dialog is read-only: rows and Fetch are off, and so is Close
        // during a switch (its result must land first).
        let idle = activity == Activity::Idle;
        let muted = cx.theme().muted_foreground;
        // Hidden rows keep their index, so a row's id names the same branch filtered or not.
        let filtering = picker.branches().len() > FILTER_AFTER;
        let query = self.filter.read(cx).value().to_string();
        // The kind choice only means something when the list holds both kinds; both it and the
        // text filter apply.
        let branches = picker.branches();
        let mixed = branches.iter().any(|b| b.local.is_some())
            && branches.iter().any(|b| b.upstream.is_some());
        let kind = if mixed { self.kind } else { Kind::All };
        let rows: Vec<AnyElement> = branches
            .iter()
            .enumerate()
            .filter(|(_, b)| kind.shows(b) && (!filtering || matches_filter(b, &query)))
            .map(|(ix, b)| {
                // A local row shows its name, and its upstream only when that is named
                // differently; a remote-only row, and every row under Remote, shows
                // `remote/name`.
                let remote = b.upstream.as_ref();
                let shown = |u: &apinata_core::RemoteBranch| format!("{}/{}", u.remote, u.name);
                let name = match kind {
                    Kind::Remote => remote.map(shown),
                    _ => b.local.clone().or_else(|| remote.map(shown)),
                };
                let upstream = remote
                    .filter(|u| {
                        kind != Kind::Remote && b.local.as_deref().is_some_and(|l| l != u.name)
                    })
                    .map(shown);
                let label = name.unwrap_or_default();
                let branch = b.clone();
                // A left-aligned row like the environment selector's: the name, its upstream
                // when it differs, and a check at the far end on the checked-out branch.
                let check = b.head.then(|| {
                    div()
                        .id("branch-head-check")
                        .test_support()
                        .child(Icon::new(IconName::Check).small())
                });
                let content = h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(SPACE_2)
                    .justify_between()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap(SPACE_1)
                            .child(
                                div()
                                    .id(("branch-name", ix))
                                    .test_support()
                                    .min_w_0()
                                    .truncate()
                                    .child(label.clone()),
                            )
                            .children(upstream.map(|u| {
                                div()
                                    .id(("branch-upstream", ix))
                                    .test_support()
                                    .aria_label(u.clone())
                                    .text_color(muted)
                                    .child(u)
                            })),
                    )
                    .children(check);
                let row = Button::new(("branch-row", ix))
                    .solid_ring(cx)
                    .ghost()
                    .flex_1()
                    .min_w_0()
                    .accessibility_label(label)
                    .child(content)
                    .lock(!idle || b.head, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let branch = branch.clone();
                        this.picker.update(cx, |p, cx| p.switch(branch, cx));
                    }));
                // Every local branch but the checked-out one can be deleted, from its button or
                // with Delete or Backspace on its focused row. Under Remote the row reads as the
                // remote branch, so it offers no delete of the local one.
                let deletable = b.local.clone().filter(|_| !b.head && kind != Kind::Remote);
                let delete = deletable.clone().map(|name| {
                    let tip = format!("Delete branch {name}");
                    ui::icon_button(("branch-delete", ix), IconName::Trash, &tip, None, cx)
                        .lock(!idle, cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ask_delete(name.clone(), window, cx)
                        }))
                });
                h_flex()
                    .w_full()
                    .gap(SPACE_1)
                    .when_some(deletable.filter(|_| idle), |el, name| {
                        el.on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                            if matches!(e.keystroke.key.as_str(), "delete" | "backspace") {
                                cx.stop_propagation();
                                this.ask_delete(name.clone(), window, cx);
                            }
                        }))
                    })
                    .child(row)
                    // A square slot on every row keeps the rows one width, button or not.
                    .child(div().flex_none().w(ROW_HEIGHT).children(delete))
                    .into_any_element()
            })
            .collect();
        let view = cx.entity().downgrade();
        let kinds = mixed.then(|| {
            let selected = Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0);
            let choice = ui::segmented(
                "branch-kind",
                ["All", "Local", "Remote"],
                selected,
                move |ix, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.kind = Kind::ALL[*ix];
                        cx.notify();
                    });
                },
            )
            .ids(["branch-kind-all", "branch-kind-local", "branch-kind-remote"]);
            div().ring_room(RingSides::ALL).child(choice)
        });
        let filter = filtering.then(|| {
            div().ring_room(RingSides::ALL).child(ui::padded_input(
                Input::new(&self.filter)
                    .id("branch-filter")
                    .w_full()
                    .bg(ui::field_fill(false, cx)),
                &self.filter,
            ))
        });
        let new_branch = self.new_branch_row(idle, cx);
        let list = if rows.is_empty() && !picker.branches().is_empty() {
            div()
                .id("branch-no-match")
                .test_support()
                .aria_label(NO_MATCH)
                .text_color(muted)
                .child(NO_MATCH)
                .into_any_element()
        } else if rows.is_empty() && activity != Activity::Listing {
            div()
                .text_color(cx.theme().muted_foreground)
                .child(EMPTY)
                .into_any_element()
        } else {
            // The rows are buttons only, so a focused row takes Enter as its press. The kit
            // body clips flush with the list, so the padding keeps a focused row's ring whole.
            v_flex()
                .key_context(ui::DIALOG_FOOTER_CONTEXT)
                .ring_room(RingSides::ALL)
                .gap(SPACE_2)
                .children(rows)
                .into_any_element()
        };
        let notice = picker.notice().cloned().map(|n| {
            let publish = match &n {
                Notice::Publish { remote, .. } => Some(
                    Button::new("branch-publish")
                        .solid_ring(cx)
                        .key_context(ui::DIALOG_FOOTER_CONTEXT)
                        .label(format!("Publish to {remote}"))
                        .lock(!idle, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.picker.update(cx, |p, cx| p.publish(cx));
                        })),
                ),
                _ => None,
            };
            // A delete is news, not a refusal, and offers to undo itself while the dialog is open.
            let deleted = matches!(n, Notice::Deleted { .. });
            let restore = deleted.then(|| {
                Button::new("branch-restore")
                    .solid_ring(cx)
                    .small()
                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                    .label("Restore")
                    .lock(!idle, cx)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.picker.update(cx, |p, cx| p.restore(cx));
                    }))
            });
            let color = match deleted {
                true => cx.theme().foreground,
                false => cx.theme().danger,
            };
            // The text can hold a name from a file, so its hidden characters are marked.
            let text = ui::display_safe(n.text().to_owned());
            // Restore rides at the right end of the notice's own line.
            let line = h_flex()
                .w_full()
                .gap(SPACE_2)
                .justify_between()
                .child(
                    div()
                        .id("branch-notice")
                        .test_support()
                        .min_w_0()
                        .aria_label(text.clone())
                        .text_color(color)
                        .child(text),
                )
                .children(restore);
            v_flex().gap(SPACE_2).child(line).children(publish)
        });
        // Always offered, in a clean repository too, where the title bar draws no count to
        // click; under a dirty refusal it sits right below the refusal's text.
        let changes = h_flex().ring_room(RingSides::ALL).child(
            Button::new("branch-open-changes")
                .solid_ring(cx)
                .key_context(ui::DIALOG_FOOTER_CONTEXT)
                .label("Open changes")
                .lock(
                    matches!(activity, Activity::Switching | Activity::Pulling),
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_changes(window, cx))),
        );
        // Without a remote there is nothing to sync with, and the buttons say so up front.
        let no_remote = picker.lacks_remote();
        let fetching = activity == Activity::Fetching;
        let fetch = Button::new("branch-fetch")
            .solid_ring(cx)
            .label(if fetching { "Fetching…" } else { "Fetch" })
            .lock(!idle || no_remote, cx)
            .when(no_remote, |b| b.tooltip(NO_REMOTE));
        let fetch = fetch.on_click(cx.listener(|this, _, _, cx| {
            this.picker.update(cx, |p, cx| p.fetch(cx));
        }));
        // A team collection syncs on its own, so it offers no pull or push.
        let root = picker.root().to_owned();
        let syncs = self.workspace.read(cx).team_status(&root).is_none();
        let sync_button = |id: &'static str, label: &'static str, busy: &'static str, on: bool| {
            Button::new(id)
                .solid_ring(cx)
                .label(if on { busy } else { label })
                .lock(!(idle || activity == Activity::Listing) || no_remote, cx)
                .when(no_remote, |b| b.tooltip(NO_REMOTE))
        };
        let pull = syncs.then(|| {
            let on = activity == Activity::Pulling;
            sync_button("branch-pull", "Pull", "Pulling…", on).on_click(cx.listener(
                |this, _, _, cx| {
                    this.picker.update(cx, |p, cx| p.pull(cx));
                },
            ))
        });
        let push = syncs.then(|| {
            let on = activity == Activity::Pushing;
            sync_button("branch-push", "Push", "Pushing…", on).on_click(cx.listener(
                |this, _, _, cx| {
                    this.picker.update(cx, |p, cx| p.push(cx));
                },
            ))
        });
        // Stop shows while git talks to the remote; a pull's fast-forward cannot stop, so it
        // stays visible but off once the fetch is over.
        let running = matches!(
            activity,
            Activity::Fetching | Activity::Pulling | Activity::Pushing
        );
        let stop = running.then(|| {
            Button::new("branch-fetch-cancel")
                .solid_ring(cx)
                .label("Stop")
                .lock(!picker.can_cancel(), cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.picker.update(cx, |p, _| p.cancel_fetch());
                }))
        });
        let close = Button::new("branch-close")
            .solid_ring(cx)
            .label("Close")
            .primary()
            .lock_filled(
                matches!(activity, Activity::Switching | Activity::Pulling),
                cx,
            )
            .on_click(|_, window, cx| window.close_dialog(cx));
        v_flex()
            .id("branch-dialog")
            .test_support()
            .gap(SPACE_2)
            .children(kinds)
            .children(filter)
            .child(list)
            .child(new_branch)
            .children(notice)
            .child(changes)
            .child(ui::dialog_footer(
                Some(fetch),
                pull.into_iter().chain(push).chain(stop),
                close,
            ))
    }
}

/// The second prompt for a branch whose commits are on no other branch: `[Cancel, Delete
/// anyway]`, with Cancel answering both Enter and Escape.
pub fn force_ask(name: &str) -> Ask {
    Ask {
        title: format!("{name} has commits that are on no other branch. Delete anyway?").into(),
        detail: Some("Those commits will be lost.".into()),
        choices: vec![
            Choice {
                id: "confirm-cancel",
                label: "Cancel".into(),
                danger: false,
            },
            Choice {
                id: "confirm-delete-anyway",
                label: "Delete anyway".into(),
                danger: true,
            },
        ],
        default: 0,
        cancel: 0,
    }
}

impl BranchView {
    // "New branch from <current>…" until clicked, then the name field with Create and Cancel.
    fn new_branch_row(&self, idle: bool, cx: &Context<Self>) -> AnyElement {
        if !self.naming {
            let from = self.picker.read(cx).current().unwrap_or("HEAD").to_owned();
            return div()
                .ring_room(RingSides::ALL)
                .child(
                    Button::new("branch-new")
                        .solid_ring(cx)
                        .ghost()
                        .label(format!("New branch from {from}…"))
                        .lock(!idle, cx)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.naming = true;
                            this.new_name.update(cx, |i, cx| i.focus(window, cx));
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        let blank = self.typed_name(cx).is_none();
        h_flex()
            .ring_room(RingSides::ALL)
            .gap(SPACE_2)
            .child(ui::padded_input(
                Input::new(&self.new_name)
                    .hidden_tokens()
                    .unmarked_badge("branch-new-name", &self.new_name, cx)
                    .id("branch-new-name")
                    .flex_1()
                    .bg(ui::field_fill(false, cx)),
                &self.new_name,
            ))
            .child(
                Button::new("branch-create")
                    .solid_ring(cx)
                    .label("Create")
                    .lock(!idle || blank, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
            )
            .child(
                Button::new("branch-new-cancel")
                    .solid_ring(cx)
                    .label("Cancel")
                    .lock(!idle, cx)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.naming = false;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}
