//! The Process section of a stdio MCP tab: the command's arguments one per row, its working
//! directory, and the environment it adds.

use apinata_core::KeyValue;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, EventEmitter, Subscription, TestSupportExt as _, Window, div};

use crate::command::Edit;
use crate::hidden_tokens::{self, HiddenTokens as _};
use crate::kv_table::{self, KvColumns, KvEvent, KvTable, header_rows, headers_from, set_text};
use crate::section::SectionEdit;
use crate::snapshot::McpView;
use crate::style::{self, SPACE_1, SPACE_2, SPACE_3};
use crate::ui::{self, SolidRing as _};

/// The muted line under the env table: the child does not inherit the whole environment.
pub const ENV_NOTE: &str =
    "The server also gets a short list of your environment, such as PATH and HOME, not all of it.";

/// Edits a stdio MCP item's args, cwd and env; each change goes out as a [`SectionEdit`].
pub struct McpProcessSection {
    // The values last loaded or sent, which a `lags` check compares a delivered edit against.
    args: Vec<String>,
    cwd: Option<String>,
    // The env as last loaded; rows find their source entries in it.
    env_base: Vec<KeyValue>,
    arg_inputs: Vec<ArgRow>,
    cwd_input: Entity<InputState>,
    env: Entity<KvTable>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for McpProcessSection {}

// One argument input. A row added by the button is `fresh` until typed into, and a fresh row
// still empty is left out of the args, so an untouched row never reaches the program.
struct ArgRow {
    input: Entity<InputState>,
    fresh: bool,
    _subs: [Subscription; 2],
}

// The typing key of the working directory input; arguments use their row index.
const CWD_KEY: (usize, u8) = (0, 1);

impl McpProcessSection {
    /// An empty section; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cwd_input = cx.new(|cx| InputState::new(window, cx).placeholder("Collection folder"));
        let env = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_columns(KvColumns::DESCRIBED, cx);
            t
        });
        let subs = vec![
            hidden_tokens::watch(&cwd_input, cx),
            cx.subscribe(&cwd_input, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.send_cwd(&text, Some(CWD_KEY), cx);
                }
            }),
            cx.subscribe(&env, |this, table, event: &KvEvent, cx| {
                let KvEvent::Changed(rows) = event;
                let edit = SectionEdit {
                    edit: Edit::McpEnv(headers_from(&this.env_base, rows)),
                    typed: table.read(cx).last_typed(),
                    lagging: kv_table::lags(&table, rows, cx),
                    loads: 0,
                };
                cx.emit(edit);
            }),
        ];
        McpProcessSection {
            args: Vec::new(),
            cwd: None,
            env_base: Vec::new(),
            arg_inputs: Vec::new(),
            cwd_input,
            env,
            _subs: subs,
        }
    }

    /// Shows `view`'s args, cwd and env without emitting an edit.
    pub fn load(&mut self, view: &McpView, window: &mut Window, cx: &mut Context<Self>) {
        self.show_args(&view.args, window, cx);
        self.args = view.args.clone();
        self.cwd = view.cwd.clone();
        set_text(
            &self.cwd_input,
            view.cwd.as_deref().unwrap_or(""),
            window,
            cx,
        );
        self.env_base = view.env.clone();
        let rows = header_rows(&self.env_base);
        self.env.update(cx, |t, cx| t.load(rows, window, cx));
        cx.notify();
    }

    /// Shows `args`, one per row, and sends them.
    pub fn set_args(&mut self, args: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_args(&args, window, cx);
        self.send_args(args, None, cx);
    }

    /// Shows `text` as the working directory and sends it.
    /// Empty text means no `cwd`, the collection folder.
    pub fn set_cwd(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        set_text(&self.cwd_input, text, window, cx);
        self.send_cwd(text, None, cx);
    }

    /// Shows `env` in the table and sends it.
    pub fn set_env(&mut self, env: Vec<KeyValue>, window: &mut Window, cx: &mut Context<Self>) {
        self.env_base = env.clone();
        let rows = header_rows(&self.env_base);
        self.env.update(cx, |t, cx| t.load(rows, window, cx));
        cx.emit(SectionEdit::new(Edit::McpEnv(env)));
    }

    /// The input of argument row `ix`.
    pub fn arg_input(&self, ix: usize) -> Option<&Entity<InputState>> {
        self.arg_inputs.get(ix).map(|row| &row.input)
    }

    /// The working directory input.
    pub fn cwd_input(&self) -> &Entity<InputState> {
        &self.cwd_input
    }

    /// Whether `edit`, which this section sent, was built from args or a cwd a load has since
    /// replaced; the env table answers for its own rows.
    pub fn lags(&self, edit: &Edit) -> bool {
        match edit {
            Edit::McpArgs(sent) => *sent != self.args,
            Edit::McpCwd(sent) => *sent != self.cwd,
            _ => false,
        }
    }

    /// Ends the typing run of each input's own undo, as at a save or a reload.
    pub fn end_typing(&self, window: &mut Window, cx: &mut App) {
        for row in &self.arg_inputs {
            ui::end_input_run(&row.input, window, cx);
        }
        ui::end_input_run(&self.cwd_input, window, cx);
    }

    // Keeps one input per argument: inputs are reused in place, so a reload while typing
    // keeps focus in the row, and only a changed count adds or drops rows at the end. A load
    // that only echoes the rows' own args leaves them, fresh empty rows included.
    fn show_args(&mut self, args: &[String], window: &mut Window, cx: &mut Context<Self>) {
        if self.typed_args(cx) == args {
            return;
        }
        self.arg_inputs.truncate(args.len());
        for (ix, arg) in args.iter().enumerate() {
            match self.arg_inputs.get_mut(ix) {
                Some(row) => {
                    row.fresh = false;
                    set_text(&row.input, arg, window, cx);
                }
                None => self.push_arg(arg, false, window, cx),
            }
        }
        cx.notify();
    }

    // Each keystroke sends the args with its row as the typing key, so a run of keystrokes in
    // one row is one undo step.
    fn push_arg(&mut self, text: &str, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let sub = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let Some(ix) = this.arg_inputs.iter().position(|r| r.input == input) else {
                return;
            };
            if !input.read(cx).value().is_empty() {
                this.arg_inputs[ix].fresh = false;
            }
            let args = this.typed_args(cx);
            this.send_args(args, Some((ix, 0)), cx);
        });
        self.arg_inputs.push(ArgRow {
            fresh,
            _subs: [sub, hidden_tokens::watch(&input, cx)],
            input,
        });
    }

    fn typed_args(&self, cx: &App) -> Vec<String> {
        self.arg_inputs
            .iter()
            .map(|r| (r.fresh, r.input.read(cx).value().to_string()))
            .filter(|(fresh, text)| !(*fresh && text.is_empty()))
            .map(|(_, text)| text)
            .collect()
    }

    fn send_args(&mut self, args: Vec<String>, typed: Option<(usize, u8)>, cx: &mut Context<Self>) {
        self.args = args.clone();
        let mut edit = SectionEdit::new(Edit::McpArgs(args));
        edit.typed = typed;
        cx.emit(edit);
        cx.notify();
    }

    fn send_cwd(&mut self, text: &str, typed: Option<(usize, u8)>, cx: &mut Context<Self>) {
        let cwd = (!text.is_empty()).then(|| text.to_owned());
        self.cwd = cwd.clone();
        let mut edit = SectionEdit::new(Edit::McpCwd(cwd));
        edit.typed = typed;
        cx.emit(edit);
    }

    // An added row shows at once but is written only when typed into.
    fn add_arg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_arg("", true, window, cx);
        if let Some(row) = self.arg_inputs.last() {
            row.input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    // Removes the row in place, so fresh rows elsewhere keep their spot.
    fn remove_arg(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.arg_inputs.len() {
            self.arg_inputs.remove(ix);
            let args = self.typed_args(cx);
            if args != self.args {
                self.send_args(args, None, cx);
            }
            cx.notify();
        }
    }

    fn arg_rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.arg_inputs.iter().enumerate().map(|(ix, row)| {
            let input = &row.input;
            h_flex()
                .gap(SPACE_1)
                .items_center()
                .child(
                    div().flex_1().min_w_0().child(ui::padded_input(
                        hidden_tokens::with_unmarked_badge(
                            Input::new(input)
                                .hidden_tokens()
                                .id(("mcp-arg", ix))
                                .bg(ui::field_fill(false, cx))
                                .font_family(cx.theme().mono_font_family.clone()),
                            ("mcp-arg", ix),
                            input,
                            cx,
                        ),
                        input,
                    )),
                )
                .child(
                    ui::icon_button(
                        ("mcp-arg-remove", ix),
                        IconName::Close,
                        "Remove argument",
                        None,
                        cx,
                    )
                    .on_click(cx.listener(move |t, _, _, cx| t.remove_arg(ix, cx))),
                )
        });
        v_flex().gap(SPACE_1).children(rows).child(
            div().child(
                Button::new("mcp-arg-add")
                    .solid_ring(cx)
                    .label("Add argument")
                    .on_click(cx.listener(|t, _, window, cx| t.add_arg(window, cx))),
            ),
        )
    }
}

impl Render for McpProcessSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = div()
            .id("mcp-env-note")
            .test_support()
            .aria_label(ENV_NOTE)
            .text_size(style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(ENV_NOTE);
        v_flex()
            .w_full()
            .gap(SPACE_3)
            .child(
                v_flex()
                    .gap(SPACE_2)
                    .child(ui::form_heading("mcp-args-heading", "Arguments"))
                    .child(self.arg_rows(cx)),
            )
            .child(
                v_flex()
                    .gap(SPACE_2)
                    .child(ui::form_heading("mcp-cwd-heading", "Working directory"))
                    .child(ui::padded_input(
                        hidden_tokens::with_unmarked_badge(
                            Input::new(&self.cwd_input)
                                .hidden_tokens()
                                .id("mcp-cwd")
                                .bg(ui::field_fill(false, cx))
                                .font_family(cx.theme().mono_font_family.clone()),
                            "mcp-cwd",
                            &self.cwd_input,
                            cx,
                        ),
                        &self.cwd_input,
                    )),
            )
            .child(
                v_flex()
                    .gap(SPACE_2)
                    .child(ui::form_heading("mcp-env-heading", "Env"))
                    .child(self.env.clone())
                    .child(note),
            )
    }
}
