//! The "Script trust" settings of a collection: whether its scripts run, whether its requests
//! may read files outside it, and which packages and files its scripts may reach. The view edits
//! the per-user script trust file in place.

use std::path::PathBuf;

use apinata_core::{FileAccess, ScriptDecision, ScriptFs, ScriptTrust};
use gpui_kit::component::button::Button;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{PathPromptOptions, Subscription, Window};

use crate::app::AppState;
use crate::approval_prompt::untrusted_text;
use crate::ui;
use crate::ui::SolidRing as _;

// The segmented options in order, each with the decision it records.
const CHOICES: [(&str, Option<ScriptDecision>); 3] = [
    ("Ask", None),
    ("Run scripts", Some(ScriptDecision::Allowed)),
    ("Never", Some(ScriptDecision::Blocked)),
];

/// When each option runs this collection's scripts, Ask's question first.
pub const DECISION_NOTE: &str = "Ask: before a send runs scripts you did not write in the app, you choose whether to run them. Run scripts: always run them, unless Run scripts is set to Never in Preferences. Never: never run them.";

/// What reading files outside the collection allows, under its checkbox.
pub const OUTSIDE_FILES_NOTE: &str = "Off: a request can only send or sign with files inside this collection's folder. Turn it on only for a collection you trust, since its requests could then send any file you can read.";

/// What the packages and file access boxes grant, under them.
pub const CAPABILITIES_NOTE: &str = "Turn these on only for a collection you trust. Its scripts can then run code from its node_modules folder and read any file in it except names starting with a dot.";

/// What forgetting the approved commands does, under its button.
pub const FORGET_NOTE: &str = "Local commands of MCP requests in this collection ask for approval again. Their open sessions close.";

/// The line shown once approved commands are forgotten, naming how many sessions closed.
pub fn forgotten_note(closed: usize) -> String {
    match closed {
        0 => "Approved commands forgotten. No sessions were open.".to_owned(),
        1 => "Approved commands forgotten. 1 open session closed.".to_owned(),
        n => format!("Approved commands forgotten. {n} open sessions closed."),
    }
}

/// The option labels in order, for tests that pin the wording.
pub fn choice_labels() -> [&'static str; 3] {
    CHOICES.map(|(label, _)| label)
}

/// Shows one collection's script decision; picking an option writes it to the trust file.
pub struct ScriptSettingsView {
    trust_file: PathBuf,
    root: PathBuf,
    decision: Option<ScriptDecision>,
    files: FileAccess,
    packages: bool,
    script_fs: ScriptFs,
    error: Option<String>,
    notice: Option<String>,
    _subs: Vec<Subscription>,
}

impl ScriptSettingsView {
    /// A view of the decision for the collection at `root` in `trust_file`, following the
    /// app's approvals when `AppState` is set so a dialog answer shows at once.
    pub fn new(trust_file: PathBuf, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        if let Some(state) = cx.try_global::<AppState>() {
            let approvals = state.approvals.clone();
            subs.push(cx.observe(&approvals, |this, _, cx| this.reload(cx)));
        }
        let mut view = ScriptSettingsView {
            trust_file,
            root,
            decision: None,
            files: FileAccess::Collection,
            packages: false,
            script_fs: ScriptFs::Off,
            error: None,
            notice: None,
            _subs: subs,
        };
        view.reload(cx);
        view
    }

    /// The collection's decision; `None` asks before scripts run.
    pub fn decision(&self) -> Option<ScriptDecision> {
        self.decision
    }

    /// The line confirming the last forget, until another change replaces it.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The last load or write error, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Re-reads the trust file; a file that fails to load shows its error.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match ScriptTrust::load(&self.trust_file) {
            Ok(store) => {
                self.decision = store.decision(&self.root);
                self.files = store.file_access(&self.root);
                self.packages = store.packages(&self.root);
                self.script_fs = store.script_fs(&self.root);
                self.error = None;
            }
            Err(e) => {
                self.decision = None;
                self.files = FileAccess::Collection;
                self.packages = false;
                self.script_fs = ScriptFs::Off;
                self.error = Some(e.to_string());
            }
        }
        cx.notify();
    }

    // Updates the store under its lock so entries written elsewhere survive; a store that
    // fails to load is never overwritten.
    fn pick(&mut self, decision: Option<ScriptDecision>, cx: &mut Context<Self>) {
        self.notice = None;
        let written = ScriptTrust::update(&self.trust_file, |store| {
            store.set_decision(&self.root, decision);
        });
        match written {
            Ok(()) => {
                self.reload(cx);
                // Other views of the decision follow the approvals model.
                if let Some(state) = cx.try_global::<AppState>() {
                    let (approvals, root) = (state.approvals.clone(), self.root.clone());
                    cx.defer(move |cx| {
                        approvals.update(cx, |a, cx| a.note_script_decision(&root, decision, cx))
                    });
                }
            }
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }
}

impl ScriptSettingsView {
    // Forgetting drops approvals and closes sessions, so it asks first; only the Forget
    // answer goes on, and Cancel, Escape or a closed window leave everything in place.
    fn confirm_forget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = crate::confirm::ask(crate::confirm::forget_launches_ask(), window, cx);
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(1) {
                let _ = this.update(cx, |v, cx| v.forget_launches(cx));
            }
        })
        .detach();
    }

    /// Forgets every local command approved for this collection, then, even when the write
    /// failed, closes the sessions started under them. A successful write says how many
    /// sessions it closed.
    pub fn forget_launches(&mut self, cx: &mut Context<Self>) {
        let written = ScriptTrust::update(&self.trust_file, |store| {
            store.forget_launches(&self.root);
        });
        let closed = crate::mcp_launches::open_under(&self.root, cx);
        match written {
            Ok(()) => {
                self.notice = Some(forgotten_note(closed));
                self.reload(cx);
            }
            Err(e) => {
                self.notice = None;
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
        if let Some(state) = cx.try_global::<AppState>() {
            let (approvals, root) = (state.approvals.clone(), self.root.clone());
            cx.defer(move |cx| approvals.update(cx, |a, cx| a.note_launches_forgotten(&root, cx)));
        }
    }

    // Written under the store's lock like a decision; a send reads it fresh from the file.
    fn set_files(&mut self, access: FileAccess, cx: &mut Context<Self>) {
        self.write(cx, |store, root| {
            store.set_file_access(root, access);
            Ok(())
        });
    }

    fn set_packages(&mut self, allowed: bool, cx: &mut Context<Self>) {
        self.write(cx, |store, root| {
            store.set_packages(root, allowed);
            Ok(())
        });
    }

    // Unticking stores Off, so a write folder never survives behind a hidden row.
    fn set_script_fs(&mut self, fs: ScriptFs, cx: &mut Context<Self>) {
        self.write(cx, |store, root| {
            store.set_script_fs(root, fs).map_err(|e| e.to_string())
        });
    }

    // The system picker cannot be confined to the collection, so the picked folder is checked
    // against the write-folder rules afterwards and refused with their reason.
    fn choose_write_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose write folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = crate::file_dialog::picked(reply, "choose a folder", cx).await else {
                return;
            };
            if let Some(dir) = paths.into_iter().next() {
                let _ = this.update(cx, |this, cx| this.set_write_folder(dir, cx));
            }
        })
        .detach();
    }

    fn set_write_folder(&mut self, picked: PathBuf, cx: &mut Context<Self>) {
        if let Err(e) = apinata_core::check_write_folder(&self.root, &picked) {
            self.error = Some(format!("The write folder was not changed: {e}"));
            cx.notify();
            return;
        }
        self.set_script_fs(ScriptFs::ReadWrite(picked), cx);
    }

    // The row under the files box: the folder's buttons, then what the grant allows.
    fn write_folder_rows(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = match &self.script_fs {
            ScriptFs::ReadWrite(folder) => Some(slash_separated(folder)),
            _ => None,
        };
        let this = cx.entity().downgrade();
        let clear_view = this.clone();
        let pick = Button::new("script-write-folder-pick")
            .solid_ring(cx)
            .label("Choose folder")
            .small()
            .on_click(move |_, window, cx| {
                let _ = this.update(cx, |v, cx| v.choose_write_folder(window, cx));
            });
        let buttons = h_flex().gap_2().child(pick).when(folder.is_some(), |el| {
            el.child(
                Button::new("script-write-folder-clear")
                    .solid_ring(cx)
                    .label("Clear")
                    .small()
                    .on_click(move |_, _, cx| {
                        let _ = clear_view.update(cx, |v, cx| v.set_script_fs(ScriptFs::Read, cx));
                    }),
            )
        });
        let note = match folder {
            Some(folder) => {
                format!("Scripts may create, change and delete any file in {folder}.")
            }
            None => "None: scripts can read files but not write them.".to_owned(),
        };
        v_flex()
            .gap_2()
            .child(ui::form_row(
                "script-write-folder-row",
                "Write folder",
                buttons,
            ))
            .child(ui::form_note("script-write-folder-note", note))
    }

    // One grant change under the store's lock; either a store error or a refused grant shows
    // in place of the reload.
    fn write(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ScriptTrust, &std::path::Path) -> Result<(), String>,
    ) {
        self.notice = None;
        let root = self.root.clone();
        let written = ScriptTrust::update(&self.trust_file, |store| change(store, &root));
        match written {
            Ok(Ok(())) => self.reload(cx),
            Ok(Err(e)) => {
                self.error = Some(e);
                cx.notify();
            }
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }
}

impl Render for ScriptSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A decision this build does not know shows no option selected.
        let selected = CHOICES
            .iter()
            .position(|(_, d)| *d == self.decision)
            .unwrap_or(CHOICES.len());
        let this = cx.entity().downgrade();
        let files_view = this.clone();
        let packages_view = this.clone();
        let fs_view = this.clone();
        let forget_view = this.clone();
        let group = ui::segmented(
            "script-decision",
            CHOICES.map(|(label, _)| label),
            selected,
            move |ix, _, cx| {
                if let Some(&(_, decision)) = CHOICES.get(*ix) {
                    let _ = this.update(cx, |v, cx| v.pick(decision, cx));
                }
            },
        );
        v_flex()
            .id("script-settings")
            .w_full()
            .gap_2()
            .child(ui::form_row(
                "script-decision-row",
                "Run this collection's scripts",
                group,
            ))
            .child(ui::form_note("script-decision-note", DECISION_NOTE))
            .child(crate::preferences::open_link(
                "script-decision-open-prefs",
                "pref-run-scripts",
                cx,
            ))
            .child(
                ui::checkbox("outside-files", self.files == FileAccess::Anywhere)
                    .label("Read files outside this collection")
                    .on_click(move |on, _, cx| {
                        let access = if *on {
                            FileAccess::Anywhere
                        } else {
                            FileAccess::Collection
                        };
                        let _ = files_view.update(cx, |v, cx| v.set_files(access, cx));
                    }),
            )
            .child(ui::form_note("outside-files-note", OUTSIDE_FILES_NOTE))
            .child(
                ui::checkbox("script-packages", self.packages)
                    .label("Load packages from node_modules")
                    .on_click(move |on, _, cx| {
                        let on = *on;
                        let _ = packages_view.update(cx, |v, cx| v.set_packages(on, cx));
                    }),
            )
            .child(
                ui::checkbox("script-files", self.script_fs != ScriptFs::Off)
                    .label("Read files in this collection")
                    .on_click(move |on, _, cx| {
                        let fs = if *on { ScriptFs::Read } else { ScriptFs::Off };
                        let _ = fs_view.update(cx, |v, cx| v.set_script_fs(fs, cx));
                    }),
            )
            .when(self.script_fs != ScriptFs::Off, |el| {
                el.child(self.write_folder_rows(cx))
            })
            .child(ui::form_note("script-capabilities-note", CAPABILITIES_NOTE))
            .child(
                h_flex().child(
                    Button::new("forget-launches")
                        .solid_ring(cx)
                        .label("Forget approved commands")
                        .small()
                        .on_click(move |_, window, cx| {
                            let _ = forget_view.update(cx, |v, cx| v.confirm_forget(window, cx));
                        }),
                ),
            )
            .child(ui::form_note("forget-launches-note", FORGET_NOTE))
            .when_some(self.notice.clone(), |el, notice| {
                el.child(ui::form_note("forget-launches-done", notice))
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(ui::form_note("config-scripts-error", untrusted_text(&error)).danger())
            })
    }
}

// The stored folder joined with `/`, so every platform shows the same text.
fn slash_separated(folder: &std::path::Path) -> String {
    folder
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
