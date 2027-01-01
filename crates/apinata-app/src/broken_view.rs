//! A tab on a file that failed to load: why it failed, its raw text read-only, and the few
//! actions that stay safe on a file the app cannot parse.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::PushToast as _;
use std::path::PathBuf;

use apinata_core::ItemPath;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Editor, EditorState, Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, Focusable, SharedString, Subscription, TestSupportExt,
    Window, div,
};

use crate::command::Command;
use crate::snapshot::LoadErrorKind;
use crate::tabs::{TabId, TabKind};
use crate::ui::SolidRing as _;
use crate::workspace::Workspace;
use crate::{style, ui};

/// The most of a file the tab shows; a longer file shows its start and says it was cut.
pub const RAW_CAP: usize = 256 * 1024;

/// A file's start as text for the read-only view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPreview {
    /// The first `cap` bytes or fewer, decoded with invalid bytes replaced.
    pub text: String,
    /// Whether the file is longer than what `text` holds.
    pub cut: bool,
}

/// The first `cap` bytes of `bytes` as text. A cut never splits a character: it backs up to
/// the start of the one it would split, and invalid bytes read as the replacement character.
pub fn raw_preview(bytes: &[u8], cap: usize) -> RawPreview {
    if bytes.len() <= cap {
        return RawPreview {
            text: String::from_utf8_lossy(bytes).into_owned(),
            cut: false,
        };
    }
    // A UTF-8 character is at most four bytes, so at most three continuation bytes back up.
    let mut end = cap;
    while end > cap.saturating_sub(3) && end > 0 && bytes[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    RawPreview {
        text: String::from_utf8_lossy(&bytes[..end]).into_owned(),
        cut: true,
    }
}

/// What the tab last read of its file.
enum Read {
    Pending,
    Shown { cut: bool },
    Failed(String),
}

/// The view of one broken-file tab; it follows its tab, so a rename keeps it on the file.
pub struct BrokenView {
    workspace: Entity<Workspace>,
    tab: TabId,
    raw: Entity<EditorState>,
    read: Read,
    // The text a read brought back, put in the editor at the next draw, which has a window.
    arrived: Option<String>,
    // The error the shown text was read for; a new one means the file changed, so it is read again.
    read_for: Option<(PathBuf, String)>,
    rename: Option<(Entity<InputState>, Subscription)>,
    focus: FocusHandle,
    hidden: crate::hidden_inlays::Watched,
    _observer: Subscription,
    _line_numbers: Option<Subscription>,
}

impl BrokenView {
    /// Shows the broken-file tab `tab` of `workspace`.
    pub fn new(
        workspace: Entity<Workspace>,
        tab: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // YAML lines stay whole and scroll sideways, as the file has them.
        let raw = cx.new(|cx| {
            EditorState::new(window, cx)
                .soft_wrap(false)
                .match_brackets(false)
        });
        let observer = cx.observe(&workspace, |this, _, cx| this.sync(cx));
        let line_numbers = ui::follow_line_numbers(&raw, window, cx);
        let hidden = crate::hidden_inlays::watch(&raw, cx);
        let mut view = BrokenView {
            workspace,
            tab,
            raw,
            read: Read::Pending,
            arrived: None,
            read_for: None,
            rename: None,
            focus: cx.focus_handle().tab_stop(true),
            hidden,
            _observer: observer,
            _line_numbers: line_numbers,
        };
        view.sync(cx);
        view
    }

    /// The raw text the view shows.
    pub fn raw_text(&self, cx: &App) -> String {
        self.raw.read(cx).value().to_string()
    }

    // The tab's root, file and the failure core reported for it, while the tab is broken.
    fn target(&self, cx: &App) -> Option<(PathBuf, ItemPath, String, LoadErrorKind)> {
        let ws = self.workspace.read(cx);
        let entry = ws.tabs().get(self.tab)?;
        let TabKind::Broken(item) = &entry.kind else {
            return None;
        };
        let snapshot = ws.snapshot(&entry.root, cx)?;
        let error = (snapshot.content.load_errors.iter())
            .find(|e| e.path == std::path::Path::new(item.as_str()))?;
        Some((
            entry.root.clone(),
            item.clone(),
            error.message.clone(),
            error.kind,
        ))
    }

    // Reads the file again whenever its path or its error changed since the last read.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let Some((root, item, message, _)) = self.target(cx) else {
            return;
        };
        let key = (item.to_path(&root), message);
        if self.read_for.as_ref() == Some(&key) {
            return;
        }
        self.read_for = Some(key);
        let (reply, answer) = async_channel::bounded(1);
        let command = Command::ReadRaw { item, reply };
        if self
            .workspace
            .update(cx, |w, cx| w.send(&root, command, cx))
            .is_none()
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            let Ok(read) = answer.recv().await else {
                return;
            };
            this.update(cx, |this, cx| {
                match read {
                    Ok(bytes) => {
                        let shown = raw_preview(&bytes, RAW_CAP);
                        this.read = Read::Shown { cut: shown.cut };
                        this.arrived = Some(shown.text);
                    }
                    Err(message) => {
                        this.read = Read::Failed(message);
                        this.arrived = Some(String::new());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn file(&self, cx: &App) -> Option<PathBuf> {
        let (root, item, ..) = self.target(cx)?;
        Some(item.to_path(&root))
    }

    fn open_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.file(cx)
            && !crate::open_external::open_path(&file, cx)
        {
            let message = "No app opened this file. Try Show in file manager instead.";
            window.push_toast(crate::ui::error_toast(message), cx);
        }
    }

    fn show_in_file_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.file(cx).and_then(|f| f.parent().map(PathBuf::from));
        if let Some(dir) = dir
            && !crate::open_external::open_path(&dir, cx)
        {
            let message = "Could not open the file manager";
            window.push_toast(crate::ui::error_toast(message), cx);
        }
    }

    fn copy_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.file(cx) {
            let text = file.display().to_string();
            crate::response_pane::copy_with_toast(text, "Copied the path", window, cx);
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if let Some((root, item, ..)) = self.target(cx) {
            self.workspace
                .update(cx, |w, cx| w.delete_item(&root, item, cx));
        }
    }

    // Swaps the file name for a field holding its name without `.yml`, all selected.
    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, item, ..)) = self.target(cx) else {
            return;
        };
        let name = item.file_name();
        let stem = name.strip_suffix(".yml").unwrap_or(name).to_owned();
        let input = crate::hidden_tokens::input(window, cx, |s| s.default_value(stem));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let subscription = cx.subscribe_in(&input, window, Self::rename_event);
        self.rename = Some((input, subscription));
        cx.notify();
    }

    // Enter hands the name to the sidebar's rename; Escape or leaving the field drops it.
    fn rename_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                if let Some((root, item, ..)) = self.target(cx)
                    && !name.is_empty()
                {
                    self.workspace
                        .update(cx, |w, cx| w.rename_item(&root, item, name, cx));
                }
                self.end_rename(window, cx);
            }
            InputEvent::Blur if window.is_window_active() => self.end_rename(window, cx),
            _ => {}
        }
    }

    fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rename = None;
        self.focus.focus(window, cx);
        cx.notify();
    }
}

impl Render for BrokenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(text) = self.arrived.take() {
            self.raw.update(cx, |e, cx| e.set_value(text, window, cx));
        }
        let root = v_flex()
            .id("broken-view")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .gap(style::SPACE_2)
            .p(style::PANE_INSET)
            .pl(style::tab_content_inset(window))
            .pt(style::tab_content_inset(window));
        let Some((root_dir, item, message, kind)) = self.target(cx) else {
            return root;
        };
        let muted = cx.theme().muted_foreground;
        let name: AnyElement = match &self.rename {
            Some((input, _)) => div()
                .id("broken-rename-field")
                .test_support()
                .w(gpui_kit::rems(16.))
                .on_action(cx.listener(|this, _: &Escape, window, cx| this.end_rename(window, cx)))
                .child(ui::padded_input(
                    Input::new(input)
                        .hidden_tokens()
                        .unmarked_badge("broken-rename-field", input, cx)
                        .xsmall()
                        .bg(ui::field_fill(false, cx)),
                    input,
                ))
                .into_any_element(),
            None => div()
                .text_size(style::TEXT_TITLE)
                .child(ui::display_safe(item.file_name().to_owned()))
                .into_any_element(),
        };
        let place = ui::display_safe(item.to_path(&root_dir).display().to_string());
        let button = |id: &'static str, label: &'static str| {
            Button::new(id).solid_ring(cx).small().label(label)
        };
        // Renaming or deleting a folder.yml, environment or collection file would change more
        // than the file, so only a request file offers them.
        let item_actions = kind == LoadErrorKind::Item;
        let actions = h_flex()
            .id("broken-actions")
            .test_support()
            .flex_wrap()
            .gap(style::SPACE_2)
            .child(
                button("broken-open-external", "Open with system app")
                    .on_click(cx.listener(|this, _, window, cx| this.open_external(window, cx))),
            )
            .child(
                button("broken-show-in-file-manager", "Show in file manager").on_click(
                    cx.listener(|this, _, window, cx| this.show_in_file_manager(window, cx)),
                ),
            )
            .child(
                button("broken-copy-path", "Copy path")
                    .on_click(cx.listener(|this, _, window, cx| this.copy_path(window, cx))),
            )
            .when(item_actions, |row| {
                row.child(
                    button("broken-rename", "Rename")
                        .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx))),
                )
                .child(
                    button("broken-delete", "Delete")
                        .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                )
            });
        let note: Option<(&'static str, SharedString)> = match &self.read {
            Read::Shown { cut: true } => Some((
                "broken-cut",
                "The file is longer than 256 KiB, so only its start is shown.".into(),
            )),
            Read::Failed(why) => Some((
                "broken-read-error",
                format!("The file could not be read: {why}").into(),
            )),
            _ => None,
        };
        root.child(
            v_flex()
                .gap(style::SPACE_1)
                .child(name)
                .child(div().text_color(muted).child(place)),
        )
        .child(
            div()
                .id("broken-error")
                .test_support()
                .text_color(cx.theme().danger)
                .child(ui::display_safe(format!(
                    "This file could not be loaded: {message}"
                ))),
        )
        .child(actions)
        .children(note.map(|(id, text)| div().id(id).test_support().text_color(muted).child(text)))
        .child(
            div()
                .id("broken-raw")
                .test_support()
                .flex_1()
                .min_h_0()
                .child(ui::ringed_editor(
                    Editor::new(&self.raw).readonly(true).h_full(),
                    &self.raw,
                )),
        )
        .children(self.hidden.note("broken-hidden", cx))
    }
}

impl Focusable for BrokenView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
