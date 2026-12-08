//! The Tools section of an MCP tab: the tools the open session listed, the selected one's
//! description and input schema, its argument draft, and Call.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div, px};

use crate::body_text::reindent_json;
use crate::editor_keys::EditorKeys;
use crate::mcp_model::{McpModel, McpPhase};
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, LockButton as _, SolidRing as _};

/// Lists an MCP tab's tools and edits the selected one's arguments.
pub struct McpToolsSection {
    model: Entity<McpModel>,
    schema: Entity<EditorState>,
    args: Entity<EditorState>,
    keys: Entity<EditorKeys>,
    // The tool whose schema the schema editor was last filled from.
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
        // The draft lives in the model; each side copies only text that differs from the
        // other, so a change never echoes back.
        let subs = vec![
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
        let mut section = McpToolsSection {
            model,
            schema,
            args,
            keys,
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

    // Shows the selected tool's schema and draft; the schema is refilled only when the
    // selection moves, the draft whenever it differs from the editor.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let selected = m.selected_tool().map(str::to_owned);
        let draft = selected.as_deref().map(|t| m.args_for(t));
        if self.schema_for != selected {
            let schema = selected
                .as_deref()
                .and_then(|name| m.tools().iter().find(|t| t.name == name))
                .map(|t| {
                    reindent_json(&t.input_schema_json)
                        .unwrap_or_else(|| t.input_schema_json.clone())
                })
                .unwrap_or_default();
            self.schema_for = selected;
            ui::sync_editor_text(&self.schema, &schema, window, cx);
        }
        if let Some(draft) = draft {
            ui::sync_editor_text(&self.args, &draft, window, cx);
        }
        cx.notify();
    }

    fn row(&self, ix: usize, name: &str, title: &str, selected: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let (active, hover, accent) = (theme.list_active, theme.list_hover, theme.primary);
        // The selected row carries the one accent, a mark on its left edge, as the sidebar does.
        let mark = div()
            .w(px(2.))
            .h_full()
            .flex_shrink_0()
            .rounded_l(style::RADIUS)
            .when(selected, |m| m.bg(accent));
        let pick = name.to_owned();
        div().child(
            h_flex()
                .id(("mcp-tool", ix))
                .test_support()
                .aria_label(name.to_owned())
                .w_full()
                .h(style::ROW_HEIGHT)
                .rounded(style::RADIUS)
                .cursor_pointer()
                .when(selected, |r| r.bg(active))
                .when(!selected, |r| r.hover(move |s| s.bg(hover)))
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(SPACE_2)
                        .truncate()
                        .child(title.to_owned()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.update(cx, |m, cx| m.select_tool(&pick, cx));
                })),
        )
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
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(editor)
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
                self.row(ix, &t.name, title, shown, cx)
            })
            .collect();
        let description = (selected.as_deref())
            .and_then(|name| m.tools().iter().find(|t| t.name == name))
            .and_then(|t| t.description.clone());
        let calling = m.is_calling();
        let callable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let call = Button::new("mcp-call")
            .solid_ring(cx)
            .primary()
            .small()
            .label(if calling { "Calling…" } else { "Call" })
            .lock_filled(!callable, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(McpToolsEvent::Call)));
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
