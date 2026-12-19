//! The Tools section of an MCP tab: the tools the open session listed, the selected one's
//! description and input schema, its argument draft, and Call.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::body_text::reindent_json;
use crate::editor_keys::EditorKeys;
use crate::mcp_list_ui::{cancel_button, pick_row};
use crate::mcp_model::{McpModel, McpPhase, McpSubject};
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, LockButton as _, SolidRing as _};

/// Lists an MCP tab's tools and edits the selected one's arguments.
pub struct McpToolsSection {
    model: Entity<McpModel>,
    schema: Entity<EditorState>,
    args: Entity<EditorState>,
    keys: Entity<EditorKeys>,
    hidden: crate::hidden_inlays::Watched,
    schema_hidden: crate::hidden_inlays::Watched,
    // The raw schema the schema editor was last filled from, so a reconnect that changes the
    // selected tool's schema refills it as a new pick does.
    schema_for: Option<String>,
    _subs: Vec<Subscription>,
}

/// Asks the editor to call the selected tool with its draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolsEvent {
    /// Call was clicked.
    Call,
}

impl EventEmitter<McpToolsEvent> for McpToolsSection {}

impl McpToolsSection {
    /// A section showing `model`'s tools and drafts.
    pub fn new(model: Entity<McpModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let wrap = crate::settings::wrap_editors(cx);
        let schema = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .soft_wrap(wrap)
        });
        let args = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .soft_wrap(wrap)
        });
        let keys = cx.new(|cx| EditorKeys::new(&args, cx));
        let hidden = crate::hidden_inlays::watch(&args, cx);
        let schema_hidden = crate::hidden_inlays::watch(&schema, cx);
        let numbers = [
            ui::follow_line_numbers(&schema, window, cx),
            ui::follow_line_numbers(&args, window, cx),
        ];
        // The draft lives in the model; each side copies only text that differs from the
        // other, so a change never echoes back.
        let mut subs = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe(&args, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.model.update(cx, |m, cx| {
                        if let Some(tool) = m.selected_tool().map(str::to_owned)
                            && m.args_for(&tool) != text
                        {
                            m.set_args(&tool, text, cx);
                        }
                    });
                }
            }),
            cx.observe(&keys, |_, _, cx| cx.notify()),
        ];
        subs.extend(numbers.into_iter().flatten());
        let mut section = McpToolsSection {
            model,
            schema,
            args,
            keys,
            hidden,
            schema_hidden,
            schema_for: None,
            _subs: subs,
        };
        section.sync(window, cx);
        section
    }

    /// The text in the arguments editor.
    pub fn args_text(&self, cx: &App) -> String {
        self.args.read(cx).value().to_string()
    }

    /// The text in the schema editor.
    pub fn schema_text(&self, cx: &App) -> String {
        self.schema.read(cx).value().to_string()
    }

    // Shows the selected tool's schema and draft; the schema is refilled only when the listed
    // schema shown changes, the draft whenever it differs from the editor.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let selected = m.selected_tool().map(str::to_owned);
        let draft = selected.as_deref().map(|t| m.args_for(t));
        let raw = (selected.as_deref())
            .and_then(|name| m.tools().iter().find(|t| t.name == name))
            .map(|t| t.input_schema_json.clone());
        if self.schema_for != raw {
            let schema = (raw.as_deref())
                .map(|raw| reindent_json(raw).unwrap_or_else(|| raw.to_owned()))
                .unwrap_or_default();
            self.schema_for = raw;
            ui::sync_editor_text(&self.schema, &schema, window, cx);
        }
        if let Some(draft) = draft {
            ui::sync_editor_text(&self.args, &draft, window, cx);
        }
        cx.notify();
    }

    // A labelled editor cell; the schema and the arguments sit side by side.
    fn editor_cell(
        &self,
        id: &'static str,
        heading: &'static str,
        editor: Editor,
        keyed: bool,
        cx: &Context<Self>,
    ) -> Div {
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h(style::EDITOR_MIN_HEIGHT)
            .gap(SPACE_1)
            .child(
                div()
                    .text_size(style::TEXT_SMALL)
                    .text_color(cx.theme().muted_foreground)
                    .child(heading),
            )
            .child({
                // Only the arguments take typing, so only they get the Vim and Emacs keys.
                let cell = div().id(id);
                let cell = if keyed {
                    crate::editor_keys::scope(cell, &self.keys, cx)
                } else {
                    cell
                };
                cell.test_support()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(editor)
                    .children(match keyed {
                        true => self.hidden.overlay("mcp-args-hidden", cx),
                        false => self.schema_hidden.overlay("mcp-schema-hidden", cx),
                    })
            })
    }
}

impl Render for McpToolsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        if m.tools().is_empty() {
            let text = match m.tools_error() {
                Some(error) => format!("Could not list tools: {error}"),
                None => "Connect to list the server's tools".to_owned(),
            };
            return div()
                .id("mcp-tools-empty")
                .test_support()
                .aria_label(text.clone())
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element();
        }
        let selected = m.selected_tool().map(str::to_owned);
        let rows: Vec<Div> = (m.tools().iter().enumerate())
            .map(|(ix, t)| {
                let title = t.title.as_deref().unwrap_or(&t.name);
                let shown = selected.as_deref() == Some(t.name.as_str());
                let name = t.name.clone();
                pick_row(
                    ("mcp-tool", ix),
                    &t.name,
                    title,
                    shown,
                    cx.listener(move |this, _, _, cx| {
                        this.model.update(cx, |m, cx| m.select_tool(&name, cx));
                    }),
                    cx,
                )
            })
            .collect();
        let description = (selected.as_deref())
            .and_then(|name| m.tools().iter().find(|t| t.name == name))
            .and_then(|t| t.description.clone());
        let calling = m.is_calling();
        let in_call = matches!(m.in_flight(), Some(McpSubject::Tool(_)));
        let callable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let call = Button::new("mcp-call").solid_ring(cx).primary().small();
        let call = if in_call {
            cancel_button(call, self.model.clone())
        } else {
            call.label("Call")
                .lock_filled(!callable, cx)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(McpToolsEvent::Call)))
        };
        let list = v_flex()
            .id("mcp-tools-list")
            .w(style::ENV_EDITOR_LIST_WIDTH)
            .flex_none()
            .gap(SPACE_1)
            .children(rows);
        let detail = v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_2)
            .child(
                h_flex()
                    .w_full()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .id("mcp-tool-description")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_color(cx.theme().muted_foreground)
                            .children(description),
                    )
                    .children(crate::editor_keys::mode_label(
                        "mcp-args-vim-mode",
                        &self.keys,
                        cx,
                    ))
                    .child(call),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .items_stretch()
                    .gap(style::SPACE_4)
                    .child(self.editor_cell(
                        "mcp-schema",
                        "Input schema",
                        Editor::new(&self.schema).readonly(true).h_full(),
                        false,
                        cx,
                    ))
                    .child(self.editor_cell(
                        "mcp-args",
                        "Arguments",
                        Editor::new(&self.args).h_full(),
                        true,
                        cx,
                    )),
            );
        h_flex()
            .id("mcp-tools")
            .items_stretch()
            .w_full()
            .flex_1()
            .gap(style::SPACE_4)
            .child(list)
            .child(detail)
            .into_any_element()
    }
}
