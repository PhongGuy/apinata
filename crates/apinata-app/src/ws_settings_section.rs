//! The Settings section of a WebSocket tab: the connect timeout and the keep-alive interval,
//! each in whole milliseconds.

use apinata_core::WsSettings;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, SharedString, Subscription, Window, div};

use crate::command::Edit;
use crate::hidden_tokens::HiddenTokens as _;
use crate::kv_table::set_text;
use crate::section::SectionEdit;
use crate::settings_section::{DIGITS_NOTE, digits};
use crate::style::{FORM_INPUT_WIDTH, SPACE_1, SPACE_2};
use crate::ui;

// The two number inputs; a refusal marks the one whose text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WsField {
    Timeout,
    KeepAlive,
}

impl WsField {
    fn id(self) -> &'static str {
        match self {
            WsField::Timeout => "ws-timeout",
            WsField::KeepAlive => "ws-keep-alive",
        }
    }
}

/// Edits a WebSocket request's settings; each valid number sends the whole settings as one
/// `Edit::WsSettings`, and text that is not a whole number sends nothing and is flagged.
pub struct WsSettingsSection {
    // The settings last sent or loaded; the base each change builds on.
    base: WsSettings,
    timeout: Entity<InputState>,
    keep_alive: Entity<InputState>,
    invalid: Option<WsField>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for WsSettingsSection {}

impl WsSettingsSection {
    /// A section showing zero for both values; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let timeout = crate::hidden_tokens::input(window, cx, |s| s.default_value("0"));
        let keep_alive = crate::hidden_tokens::input(window, cx, |s| s.default_value("0"));
        let watch = |field: WsField, input: &Entity<InputState>, cx: &mut Context<Self>| {
            cx.subscribe(input, move |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.number(field, digits::<u64>(&text), cx);
                }
            })
        };
        let subs = vec![
            watch(WsField::Timeout, &timeout, cx),
            watch(WsField::KeepAlive, &keep_alive, cx),
        ];
        WsSettingsSection {
            base: WsSettings::new(0, 0),
            timeout,
            keep_alive,
            invalid: None,
            _subs: subs,
        }
    }

    /// Shows `settings` from a snapshot without emitting an edit.
    pub fn load(&mut self, settings: WsSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.base = settings;
        self.invalid = None;
        set_text(&self.timeout, &settings.timeout.to_string(), window, cx);
        let keep_alive = settings.keep_alive_interval.to_string();
        set_text(&self.keep_alive, &keep_alive, window, cx);
        cx.notify();
    }

    /// Ends the typing run of each input's own undo, as at a save or a reload.
    pub fn end_typing(&self, window: &mut Window, cx: &mut App) {
        ui::end_input_run(&self.timeout, window, cx);
        ui::end_input_run(&self.keep_alive, window, cx);
    }

    /// Whether `edit`, which this section sent, was built from settings a load has since
    /// replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        matches!(edit, Edit::WsSettings(sent) if *sent != self.base)
    }

    // A typed number either updates its field and is sent, or is refused and only flagged.
    fn number(&mut self, field: WsField, value: Option<u64>, cx: &mut Context<Self>) {
        match value {
            Some(n) => {
                self.invalid = self.invalid.filter(|f| *f != field);
                match field {
                    WsField::Timeout => self.base.timeout = n,
                    WsField::KeepAlive => self.base.keep_alive_interval = n,
                }
                cx.emit(SectionEdit::new(Edit::WsSettings(self.base)));
            }
            None => self.invalid = Some(field),
        }
        cx.notify();
    }

    // `field`'s input in milliseconds, marked while its last typed text stands refused, with
    // the refusal under it.
    fn number_row(&self, field: WsField, window: &Window, cx: &App) -> Div {
        let id = field.id();
        let state = match field {
            WsField::Timeout => &self.timeout,
            WsField::KeepAlive => &self.keep_alive,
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
                el.child(ui::field_error("ws-settings-error", DIGITS_NOTE, cx))
            })
    }
}

impl Render for WsSettingsSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap(SPACE_2)
            .child(
                ui::form_row(
                    "ws-row-timeout",
                    "Timeout",
                    self.number_row(WsField::Timeout, window, cx),
                )
                .hint(
                    "ws-timeout-hint",
                    "How long to wait for the connection; 0 uses the default.",
                ),
            )
            .child(
                ui::form_row(
                    "ws-row-keep-alive",
                    "Keep-alive interval",
                    self.number_row(WsField::KeepAlive, window, cx),
                )
                .hint(
                    "ws-keep-alive-hint",
                    "How often to ping the server; 0 turns it off.",
                ),
            )
    }
}
