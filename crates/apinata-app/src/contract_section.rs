//! The collection's Contract section: whether responses are checked against an OpenAPI
//! description, where that description is, and a way to load it again.

use apinata_core::contract::ContractSetting;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Entity, EventEmitter, SharedString, Subscription, TestSupportExt as _, Window, div,
};

use crate::command::Edit;
use crate::hidden_tokens::HiddenTokens as _;
use crate::section::SectionEdit;
use crate::style;
use crate::ui;
use crate::ui::SolidRing as _;

/// Emitted when the person presses "Fetch again".
pub struct ContractRefetch;

/// The collection's contract checks: a switch, the description's link or file, and a way to
/// load it again.
pub struct ContractSection {
    enabled: bool,
    source: Entity<InputState>,
    // What was last loaded or sent. An edit is sent only when the section shows something
    // else, so showing a setting that arrived in a snapshot is never an edit of its own.
    last: ContractSetting,
    status: Option<SharedString>,
    _sub: Subscription,
}

impl EventEmitter<SectionEdit> for ContractSection {}
impl EventEmitter<ContractRefetch> for ContractSection {}

impl ContractSection {
    /// An empty section, switched off.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = crate::hidden_tokens::input(window, cx, |s| {
            s.placeholder("openapi.json or https://api.example.com/openapi.json")
        });
        let sub = cx.subscribe(&source, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.emit(cx);
            }
        });
        ContractSection {
            enabled: false,
            source,
            last: ContractSetting::default(),
            status: None,
            _sub: sub,
        }
    }

    /// Shows `setting` without emitting an edit.
    pub fn load(&mut self, setting: &ContractSetting, window: &mut Window, cx: &mut Context<Self>) {
        self.enabled = setting.enabled;
        self.last = setting.clone();
        let text = setting.source.as_deref().unwrap_or_default();
        // Text that already means this source stays, spaces and caret included.
        if self.setting(cx).source != setting.source {
            ui::sync_input_text(&self.source, text, window, cx);
        }
        cx.notify();
    }

    /// What the section shows now; an empty source box is `None`.
    pub fn setting(&self, cx: &App) -> ContractSetting {
        let text = self.source.read(cx).value();
        let source = Some(text.trim()).filter(|s| !s.is_empty());
        ContractSetting::new(self.enabled, source.map(str::to_owned))
    }

    /// Whether `edit` is older than what the section shows.
    pub fn lags(&self, edit: &Edit, cx: &App) -> bool {
        matches!(edit, Edit::Contract(sent) if *sent != self.setting(cx))
    }

    /// The line under the button: what the last "Fetch again" found.
    pub fn set_status(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        self.status = status.map(SharedString::from);
        cx.notify();
    }

    /// The line under the button, when one is shown.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    fn emit(&mut self, cx: &mut Context<Self>) {
        let setting = self.setting(cx);
        if setting == self.last {
            return;
        }
        self.last = setting.clone();
        cx.emit(SectionEdit::new(Edit::Contract(setting)));
        cx.notify();
    }
}

impl Render for ContractSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = ui::checkbox("contract-enabled", self.enabled).on_click(cx.listener(
            |this, on: &bool, _, cx| {
                this.enabled = *on;
                this.emit(cx);
            },
        ));
        let refetch = Button::new("contract-refetch")
            .solid_ring(cx)
            .label("Fetch again")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ContractRefetch)));
        let muted = cx.theme().muted_foreground;
        let status = self.status.clone().map(|text| {
            div()
                .id("contract-status")
                .test_support()
                .aria_label(text.clone())
                .text_size(style::TEXT_SMALL)
                .text_color(muted)
                .child(text)
        });
        v_flex()
            .gap(style::SPACE_2)
            .child(ui::form_row(
                "contract-enabled-row",
                "Check responses",
                enabled,
            ))
            .child(
                ui::form_row(
                    "contract-source-row",
                    "Description",
                    ui::padded_input(
                        Input::new(&self.source)
                            .hidden_tokens()
                            .unmarked_badge("contract-source", &self.source, cx)
                            .id("contract-source")
                            .w(style::WIDE_INPUT_WIDTH)
                            .bg(ui::field_fill(false, cx)),
                        &self.source,
                    ),
                )
                .hint(
                    "contract-source-note",
                    "A link or a file. Empty uses the description this collection was imported from.",
                ),
            )
            .child(h_flex().child(refetch))
            .children(status)
    }
}
