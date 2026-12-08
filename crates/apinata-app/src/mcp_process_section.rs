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
    arg_inputs: Vec<(Entity<InputState>, Subscription)>,
    cwd_input: Entity<InputState>,
    env: Entity<KvTable>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for McpProcessSection {}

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
            cx.subscribe(&cwd_input, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.send_cwd(&text, cx);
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
        self.send_args(args, cx);
    }

    /// Shows `text` as the working directory and sends it.
    /// Empty text means no `cwd`, the collection folder.
    pub fn set_cwd(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        set_text(&self.cwd_input, text, window, cx);
        self.send_cwd(text, cx);
    }

    /// Shows `env` in the table and sends it.
    pub fn set_env(&mut self, env: Vec<KeyValue>, window: &mut Window, cx: &mut Context<Self>) {
        self.env_base = env.clone();
        let rows = header_rows(&self.env_base);
        self.env.update(cx, |t, cx| t.load(rows, window, cx));
        cx.emit(SectionEdit::new(Edit::McpEnv(env)));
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
        for (input, _) in &self.arg_inputs {
            ui::end_input_run(input, window, cx);
        }
        ui::end_input_run(&self.cwd_input, window, cx);
    }

    // Keeps one input per argument: inputs are reused in place, so a reload while typing
    // keeps focus in the row, and only a changed count adds or drops rows at the end.
    fn show_args(&mut self, args: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.arg_inputs.truncate(args.len());
        for (ix, arg) in args.iter().enumerate() {
            match self.arg_inputs.get(ix) {
                Some((input, _)) => set_text(input, arg, window, cx),
                None => {
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(arg));
                    let sub = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            let args = this.typed_args(cx);
                            this.send_args(args, cx);
                        }
                    });
                    self.arg_inputs.push((input, sub));
                }
            }
        }
        cx.notify();
    }

    fn typed_args(&self, cx: &App) -> Vec<String> {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        self.arg_inputs.iter().map(|(i, _)| value(i)).collect()
    }

    fn send_args(&mut self, args: Vec<String>, cx: &mut Context<Self>) {
        self.args = args.clone();
        cx.emit(SectionEdit::new(Edit::McpArgs(args)));
        cx.notify();
    }

    fn send_cwd(&mut self, text: &str, cx: &mut Context<Self>) {
        let cwd = (!text.is_empty()).then(|| text.to_owned());
        self.cwd = cwd.clone();
        cx.emit(SectionEdit::new(Edit::McpCwd(cwd)));
    }

    // An added row is an empty argument at once, so a reload keeps the row it shows.
    fn add_arg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut args = self.typed_args(cx);
        args.push(String::new());
        self.set_args(args, window, cx);
        if let Some((input, _)) = self.arg_inputs.last() {
            input.update(cx, |i, cx| i.focus(window, cx));
        }
    }

    fn remove_arg(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut args = self.typed_args(cx);
        if ix < args.len() {
            args.remove(ix);
            self.set_args(args, window, cx);
        }
    }

    fn arg_rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.arg_inputs.iter().enumerate().map(|(ix, (input, _))| {
            h_flex()
                .gap(SPACE_1)
                .items_center()
                .child(
                    div().flex_1().min_w_0().child(ui::padded_input(
                        Input::new(input)
                            .id(("mcp-arg", ix))
                            .bg(ui::field_fill(false, cx))
                            .font_family(cx.theme().mono_font_family.clone()),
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
                    .on_click(cx.listener(move |t, _, window, cx| t.remove_arg(ix, window, cx))),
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
                        Input::new(&self.cwd_input)
                            .id("mcp-cwd")
                            .bg(ui::field_fill(false, cx))
                            .font_family(cx.theme().mono_font_family.clone()),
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
