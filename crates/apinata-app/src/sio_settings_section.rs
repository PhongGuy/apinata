//! The Settings section of a Socket.IO tab: the handshake path, the connect-auth JSON, and the
//! handshake and ack timeouts in whole milliseconds.

use apinata_core::SioSettings;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, Entity, EventEmitter, SharedString, Subscription, TestSupportExt as _, Window, div,
};

use crate::command::Edit;
use crate::editor_keys::{self, EditorKeys};
use crate::hidden_tokens::HiddenTokens as _;
use crate::kv_table::set_text;
use crate::section::SectionEdit;
use crate::settings_section::{DIGITS_NOTE, digits};
use crate::snapshot::SioView;
use crate::style::{self, FORM_INPUT_WIDTH, SPACE_1, SPACE_2};
use crate::ui;

// The two number inputs; a refusal marks the one whose text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SioField {
    Timeout,
    AckTimeout,
}

impl SioField {
    fn id(self) -> &'static str {
        match self {
            SioField::Timeout => "sio-timeout",
            SioField::AckTimeout => "sio-ack-timeout",
        }
    }
}

/// Edits a Socket.IO request's path, connect auth and timeouts; each change sends one whole
/// value: `Edit::SioPath`, `Edit::SioConnectAuth` (blank text is `None`) or `Edit::SioSettings`.
pub struct SioSettingsSection {
    // The values last sent or loaded; a change is compared against and built on them.
    path: String,
    auth: Option<String>,
    base: SioSettings,
    path_input: Entity<InputState>,
    auth_editor: Entity<EditorState>,
    // The auth editor's key map, so Vim and Emacs keys reach it as they do other editors.
    auth_keys: Entity<EditorKeys>,
    auth_hidden: crate::hidden_inlays::Watched,
    timeout: Entity<InputState>,
    ack_timeout: Entity<InputState>,
    invalid: Option<SioField>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for SioSettingsSection {}

impl SioSettingsSection {
    /// An empty section; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path_input = crate::hidden_tokens::input(window, cx, |s| s.placeholder("/socket.io/"));
        let auth_editor = cx.new(|cx| EditorState::new(window, cx).language("json"));
        let timeout = crate::hidden_tokens::input(window, cx, |s| s.default_value("0"));
        let ack_timeout = crate::hidden_tokens::input(window, cx, |s| s.default_value("0"));
        let watch = |field: SioField, input: &Entity<InputState>, cx: &mut Context<Self>| {
            cx.subscribe(input, move |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.number(field, digits::<u64>(&text), cx);
                }
            })
        };
        let auth_keys = cx.new(|cx| EditorKeys::new(&auth_editor, cx));
        let auth_hidden = crate::hidden_inlays::watch(&auth_editor, cx);
        let follow_numbers = ui::follow_line_numbers(&auth_editor, window, cx);
        // The path and auth go out per keystroke, so Connect never reads a stale draft.
        let mut subs = vec![
            cx.observe(&auth_keys, |_, _, cx| cx.notify()),
            cx.subscribe(&path_input, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    if text != this.path {
                        this.path = text.clone();
                        cx.emit(SectionEdit::new(Edit::SioPath(text)));
                    }
                }
            }),
            cx.subscribe(&auth_editor, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    let auth = (!text.trim().is_empty()).then_some(text);
                    if auth != this.auth {
                        this.auth = auth.clone();
                        cx.emit(SectionEdit::new(Edit::SioConnectAuth(auth)));
                    }
                }
            }),
            watch(SioField::Timeout, &timeout, cx),
            watch(SioField::AckTimeout, &ack_timeout, cx),
        ];
        subs.extend(follow_numbers);
        SioSettingsSection {
            path: String::new(),
            auth: None,
            base: SioSettings::new(0, 0),
            path_input,
            auth_editor,
            auth_keys,
            auth_hidden,
            timeout,
            ack_timeout,
            invalid: None,
            _subs: subs,
        }
    }

    /// Shows the path, connect auth and settings of `view` without emitting an edit.
    pub fn load(&mut self, view: &SioView, window: &mut Window, cx: &mut Context<Self>) {
        self.path = view.path.clone();
        self.auth = view.connect_auth.clone();
        self.base = view.settings;
        self.invalid = None;
        set_text(&self.path_input, &view.path, window, cx);
        let auth = view.connect_auth.as_deref().unwrap_or_default();
        ui::sync_editor_text(&self.auth_editor, auth, window, cx);
        set_text(
            &self.timeout,
            &view.settings.timeout.to_string(),
            window,
            cx,
        );
        let ack = view.settings.ack_timeout.to_string();
        set_text(&self.ack_timeout, &ack, window, cx);
        cx.notify();
    }

    /// Whether `edit`, which this section sent, was built from values a load has since
    /// replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        match edit {
            Edit::SioPath(sent) => *sent != self.path,
            Edit::SioConnectAuth(sent) => *sent != self.auth,
            Edit::SioSettings(sent) => *sent != self.base,
            _ => false,
        }
    }

    /// Ends the typing run in its inputs, so the next keystroke starts its own undo step.
    pub fn end_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ui::end_input_run(&self.path_input, window, cx);
        ui::end_editor_run(&self.auth_editor, window, cx);
        ui::end_input_run(&self.timeout, window, cx);
        ui::end_input_run(&self.ack_timeout, window, cx);
    }

    // A typed number either updates its field and is sent, or is refused and only flagged.
    fn number(&mut self, field: SioField, value: Option<u64>, cx: &mut Context<Self>) {
        match value {
            Some(n) => {
                self.invalid = self.invalid.filter(|f| *f != field);
                let mut next = self.base;
                match field {
                    SioField::Timeout => next.timeout = n,
                    SioField::AckTimeout => next.ack_timeout = n,
                }
                if next != self.base {
                    self.base = next;
                    cx.emit(SectionEdit::new(Edit::SioSettings(next)));
                }
            }
            None => self.invalid = Some(field),
        }
        cx.notify();
    }

    // `field`'s input in milliseconds, marked while its last typed text stands refused, with
    // the refusal under it.
    fn number_row(&self, field: SioField, window: &Window, cx: &App) -> Div {
        let id = field.id();
        let state = match field {
            SioField::Timeout => &self.timeout,
            SioField::AckTimeout => &self.ack_timeout,
        };
        let refused = self.invalid == Some(field);
        let input = ui::invalid_input(
            Input::new(state)
                .hidden_tokens()
                .id(id)
                .w(FORM_INPUT_WIDTH)
                .bg(ui::field_fill(false, cx)),
            div().w(FORM_INPUT_WIDTH).flex_none(),
            state,
            refused,
            (
                SharedString::from(format!("{id}-danger-ring")).into(),
                SharedString::from(format!("{id}-invalid-icon")).into(),
            ),
            window,
            cx,
        );
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_1)
            .child(ui::with_unit(input, format!("{id}-unit"), "ms", cx))
            .when(refused, |el| {
                el.child(ui::field_error("sio-settings-error", DIGITS_NOTE, cx))
            })
    }
}

impl Render for SioSettingsSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path = ui::padded_input(
            Input::new(&self.path_input)
                .hidden_tokens()
                .unmarked_badge("sio-path", &self.path_input, cx)
                .id("sio-path")
                .w(style::WIDE_INPUT_WIDTH)
                .bg(ui::field_fill(false, cx)),
            &self.path_input,
        );
        let editor = editor_keys::scope(div().id("sio-connect-auth"), &self.auth_keys, cx)
            .test_support()
            .w_full()
            .h(style::EDITOR_MIN_HEIGHT)
            .child(ui::ringed_editor(
                Editor::new(&self.auth_editor).h_full(),
                &self.auth_editor,
            ));
        let auth = v_flex()
            .w_full()
            .gap(SPACE_1)
            .children(editor_keys::mode_label(
                "sio-connect-auth-vim-mode",
                &self.auth_keys,
                cx,
            ))
            .child(editor)
            .child(self.auth_hidden.reserved("sio-connect-auth-hidden", cx));
        v_flex()
            .gap(SPACE_2)
            .child(
                ui::form_row("sio-row-path", "Path", path)
                    .hint("sio-path-hint", "The server's Socket.IO path."),
            )
            .child(
                ui::form_row(
                    "sio-row-timeout",
                    "Timeout",
                    self.number_row(SioField::Timeout, window, cx),
                )
                .hint(
                    "sio-timeout-hint",
                    "How long to wait for the connection; 0 uses the default.",
                ),
            )
            .child(
                ui::form_row(
                    "sio-row-ack-timeout",
                    "Ack timeout",
                    self.number_row(SioField::AckTimeout, window, cx),
                )
                .hint(
                    "sio-ack-timeout-hint",
                    "How long an emit waits for its ack; 0 uses the default.",
                ),
            )
            .child(
                ui::form_row("sio-row-connect-auth", "Connect auth", auth).hint(
                    "sio-connect-auth-hint",
                    "A JSON object sent with the connect; leave it blank to send none.",
                ),
            )
    }
}
