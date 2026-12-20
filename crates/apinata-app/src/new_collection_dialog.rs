//! The New collection dialog: a name and a location in, a new open collection out, made a git
//! repository too when the box is ticked and the location may hold a new one.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::LockButton as _;
use crate::ui::PushToast as _;
use crate::ui::SolidRing as _;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Entity, Focusable, Global, PathPromptOptions, Subscription, TestSupportExt, WeakEntity,
    Window, div,
};

use crate::style::{SHORT_FORM_LABEL_WIDTH, SPACE_2};
use crate::ui;
use crate::workspace::Workspace;
use apinata_core::{GitOptions, InitCheck};

/// The dialog's body and state.
pub struct NewCollectionView {
    workspace: Entity<Workspace>,
    name: Entity<InputState>,
    location: Entity<InputState>,
    // Whether the location may become a new repository; None while that is being checked.
    git_offered: Option<bool>,
    git_checked: bool,
    // Counts location changes, so a check that finishes after a newer one is dropped.
    check_round: u64,
    creating: bool,
    // Why the last Create failed; cleared by any edit.
    failure: Option<String>,
    _subscriptions: Vec<Subscription>,
}

// The most recently opened dialog's view; it lapses once the dialog lets go of it.
struct OpenView(WeakEntity<NewCollectionView>);
impl Global for OpenView {}

/// The open dialog's view, for tests and the pilot; None when no dialog is open.
pub fn current(cx: &App) -> Option<Entity<NewCollectionView>> {
    cx.try_global::<OpenView>().and_then(|v| v.0.upgrade())
}

/// Opens the dialog over `window` with `location` filled in and the name focused.
pub fn open(
    workspace: &Entity<Workspace>,
    location: &Path,
    window: &mut Window,
    cx: &mut App,
) -> Entity<NewCollectionView> {
    let view = cx.new(|cx| {
        let name = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Collection name"));
        let location = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Folder"));
        // Enter in either field creates, as the button does; a typed location is checked again.
        let typed = |this: &mut NewCollectionView,
                     input: &Entity<InputState>,
                     e: &InputEvent,
                     window: &mut Window,
                     cx: &mut Context<NewCollectionView>| match e {
            InputEvent::Change if *input == this.location => this.location_changed(cx),
            InputEvent::Change => this.edited(cx),
            InputEvent::PressEnter { .. } => this.create(window, cx),
            _ => {}
        };
        let subscriptions = vec![
            cx.subscribe_in(&name, window, typed),
            cx.subscribe_in(&location, window, typed),
        ];
        NewCollectionView {
            workspace: workspace.clone(),
            name,
            location,
            git_offered: None,
            git_checked: true,
            check_round: 0,
            creating: false,
            failure: None,
            _subscriptions: subscriptions,
        }
    });
    view.update(cx, |v, cx| v.set_location(location, window, cx));
    cx.set_global(OpenView(view.downgrade()));
    let body = view.clone();
    crate::ui::open_dialog(window, cx, move |dialog, window, _| {
        crate::dialog_frame::place(dialog, window)
            .title("New collection")
            .close_button(false)
            .on_ok(|_, _, _| false)
            .child(body.clone())
    });
    view.read(cx)
        .name
        .read(cx)
        .focus_handle(cx)
        .focus(window, cx);
    view
}

impl NewCollectionView {
    /// The name field's text.
    pub fn name(&self, cx: &App) -> String {
        self.name.read(cx).value().to_string()
    }

    /// The location field's text, as a path.
    pub fn location(&self, cx: &App) -> PathBuf {
        PathBuf::from(self.location.read(cx).value().trim())
    }

    /// Whether "Create a git repository" is offered: git is on and found, and the location is
    /// outside any repository. None while the location is being checked.
    pub fn git_offered(&self) -> Option<bool> {
        self.git_offered
    }

    /// Whether the box is ticked; it starts ticked.
    pub fn git_checked(&self) -> bool {
        self.git_checked
    }

    /// Ticks or clears the box.
    pub fn set_git_checked(&mut self, on: bool, cx: &mut Context<Self>) {
        self.git_checked = on;
        cx.notify();
    }

    /// Sets the name.
    pub fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_value(name, window, cx));
        self.edited(cx);
    }

    /// Sets the location and checks it again.
    pub fn set_location(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let text = dir.display().to_string();
        self.location
            .update(cx, |i, cx| i.set_value(&text, window, cx));
        self.location_changed(cx);
    }

    /// What keeps Create from running, in words; None when the form is ready.
    pub fn problem(&self, cx: &App) -> Option<String> {
        if self.creating {
            return Some("Creating…".to_owned());
        }
        if let Some(failure) = &self.failure {
            return Some(failure.clone());
        }
        let name = self.name(cx);
        let name = name.trim();
        if name.is_empty() {
            return Some("Enter a name".to_owned());
        }
        if name == "." || name == ".." || name.contains(['/', '\\']) {
            return Some("A name cannot be . or .. or contain / or \\".to_owned());
        }
        let location = self.location(cx);
        if location.as_os_str().is_empty() {
            return Some("Choose a location".to_owned());
        }
        let target = location.join(name);
        std::fs::symlink_metadata(&target).is_ok().then(|| {
            format!(
                "A folder named {name} already exists here. To fill an empty folder, use Open collection."
            )
        })
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.failure = None;
        cx.notify();
    }

    // Asks off the UI thread whether the location may hold a new repository; a newer change
    // makes an older answer stale.
    fn location_changed(&mut self, cx: &mut Context<Self>) {
        self.failure = None;
        self.check_round += 1;
        let round = self.check_round;
        let options = self.workspace.read(cx).git_options().cloned();
        let dir = self.location(cx);
        let Some(options) = options.filter(|_| !dir.as_os_str().is_empty()) else {
            self.git_offered = Some(false);
            cx.notify();
            return;
        };
        self.git_offered = None;
        cx.notify();
        let check = cx.background_spawn(async move {
            matches!(
                apinata_core::init_check(&dir, &options),
                Ok(InitCheck::Ready)
            )
        });
        cx.spawn(async move |this, cx| {
            let ready = check.await;
            let _ = this.update(cx, |this, cx| {
                if this.check_round == round {
                    this.git_offered = Some(ready);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Creates the collection, then the repository when the box is offered and ticked, and
    /// opens it. A failed create stays on the form; a failed init still opens the collection
    /// and says why in a toast.
    pub fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem(cx).is_some() {
            cx.notify();
            return;
        }
        let target = self.location(cx).join(self.name(cx).trim());
        let git: Option<GitOptions> = (self.git_checked && self.git_offered == Some(true))
            .then(|| self.workspace.read(cx).git_options().cloned())
            .flatten();
        self.creating = true;
        cx.notify();
        let job = cx.background_spawn(async move {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
            }
            let root = crate::save_draft::create_collection(&target)?;
            let failed = git.and_then(|options| {
                apinata_core::init_repo(&root, &options)
                    .err()
                    .map(|e| crate::sentence_case::sentence_case(&e.to_string()))
            });
            Ok::<_, String>((root, failed))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((root, failed)) => {
                    window.close_dialog(cx);
                    this.workspace.update(cx, |w, cx| w.open_revealed(root, cx));
                    if let Some(reason) = failed {
                        window.push_toast(
                            crate::ui::error_toast(crate::git_init::not_created_text(&reason)),
                            cx,
                        );
                    }
                }
                Err(message) => {
                    this.creating = false;
                    this.failure = Some(message);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // Asks for the location; a cancelled prompt changes nothing.
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose location".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = crate::file_dialog::picked(reply, "choose a folder", cx).await else {
                return;
            };
            if let Some(dir) = paths.into_iter().next() {
                let _ = this.update_in(cx, |this, window, cx| this.set_location(&dir, window, cx));
            }
        })
        .detach();
    }
}

impl Render for NewCollectionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An empty name is the form's starting state, so it only holds Create back unspoken.
        let problem = self.problem(cx);
        let shown = problem
            .clone()
            .filter(|_| !self.name(cx).trim().is_empty() && !self.creating);
        let error = shown.map(|message| {
            div()
                .id("new-collection-error")
                .test_support()
                .text_color(cx.theme().danger)
                .child(message)
        });
        let field = |id: &'static str, input: &Entity<InputState>| {
            ui::padded_input(
                Input::new(input)
                    .hidden_tokens()
                    .unmarked_badge(id, input, cx)
                    .id(id)
                    .w_full()
                    .bg(ui::field_fill(false, cx)),
                input,
            )
        };
        let name_row = ui::form_row(
            "new-collection-name-row",
            "Name",
            field("new-collection-name", &self.name),
        )
        .label_width(SHORT_FORM_LABEL_WIDTH);
        let location_row = ui::form_row(
            "new-collection-location-row",
            "Location",
            h_flex()
                .w_full()
                .min_w_0()
                .gap(SPACE_2)
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(field("new-collection-location", &self.location)),
                )
                .child(
                    // Browse sits beside the field and takes Enter as its own press.
                    Button::new("new-collection-browse")
                        .solid_ring(cx)
                        .key_context(ui::DIALOG_FOOTER_CONTEXT)
                        .flex_none()
                        .label("Browse…")
                        .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                ),
        )
        .label_width(SHORT_FORM_LABEL_WIDTH);
        let git = (self.git_offered == Some(true)).then(|| {
            ui::checkbox("new-collection-git", self.git_checked)
                .label("Create a git repository")
                .on_click(cx.listener(|this, on: &bool, _, cx| this.set_git_checked(*on, cx)))
        });
        v_flex()
            .id("new-collection-dialog")
            .test_support()
            .gap(SPACE_2)
            .child(name_row)
            .child(location_row)
            .children(git)
            .children(error)
            .child(ui::dialog_footer(
                Some(
                    Button::new("new-collection-cancel")
                        .solid_ring(cx)
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
                [],
                Button::new("new-collection-create")
                    .solid_ring(cx)
                    .label("Create")
                    .primary()
                    .lock_filled(problem.is_some(), cx)
                    .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
            ))
    }
}
