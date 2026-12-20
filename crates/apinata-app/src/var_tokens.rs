//! `{{name}}` placeholders in text fields: a tint per placeholder by what it resolves to,
//! and a tooltip with its scope and value, then each scope it shadows struck through,
//! while the pointer is over it.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use apinata_core::{
    ScopedVariable, VarScope, VariableInfo, VariableSet, placeholders, prompt_label,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{EditorState, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, ElementId, Entity, Focusable, IntoElement,
    MouseMoveEvent, Pixels, SharedString, StyleRefinement, TestSupportExt, WeakEntity, Window,
    anchored, canvas, deferred, div, fill,
};

use crate::header_complete::Hint;
use crate::style;
use crate::theme::{VarKind, var_tint};
use crate::var_complete;

/// What a secret's tooltip shows in place of its value.
pub const SECRET_DOTS: &str = "••••••";
/// The tooltip on a `{{?label}}` prompt.
pub const PROMPT_TIP: &str = "Prompt · asked on send";
/// The longest value a tooltip shows before cutting it with an ellipsis, in characters.
pub const TIP_VALUE_CHARS: usize = 120;

/// One placeholder in a field's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Byte range of `{{...}}`, braces included.
    pub range: Range<usize>,
    /// What it resolves to.
    pub kind: VarKind,
    /// The tooltip's accessible text: its lines' labels, one per line.
    pub tip: String,
    /// The tooltip's lines, the winning definition first.
    pub lines: Vec<TipLine>,
}

/// One tooltip line: a scope and the value it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipLine {
    /// `{scope} · {value}`, or why the placeholder fails.
    pub text: String,
    /// Whether a higher scope defines the name too, so a send does not use this value.
    pub shadowed: bool,
}

impl TipLine {
    /// What a screen reader hears, since the strike-through is not read aloud.
    pub fn label(&self) -> String {
        if self.shadowed {
            format!("{}, overridden", self.text)
        } else {
            self.text.clone()
        }
    }
}

impl Token {
    fn new(range: Range<usize>, kind: VarKind, lines: Vec<TipLine>) -> Token {
        let tip = lines
            .iter()
            .map(TipLine::label)
            .collect::<Vec<_>>()
            .join("\n");
        Token {
            range,
            kind,
            tip,
            lines,
        }
    }
}

/// The name of the placeholder the caret at byte `cursor` touches, braces included, else the
/// partial name being typed after an open `{{`.
pub fn name_at(text: &str, cursor: usize) -> Option<String> {
    let whole = placeholders(text)
        .into_iter()
        .find(|(range, _)| range.start <= cursor && cursor <= range.end)
        .map(|(_, name)| name.trim().to_owned());
    whole
        .or_else(|| {
            let q = var_complete::query_at(text, cursor)?;
            text.get(q.replace).map(str::to_owned)
        })
        .filter(|name| !name.is_empty())
}

// The focused field's text and caret when the palette opened; the field can lose its caret
// while the palette holds focus.
struct CaretMemo {
    field: WeakEntity<InputState>,
    text: SharedString,
    cursor: usize,
}

impl gpui_kit::Global for CaretMemo {}

/// Remembers the focused single-line field's caret, for a command the palette runs on it.
pub fn remember_caret(window: &Window, cx: &mut App) {
    if let Some(field) = crate::percent_codec::focused_field(window, cx) {
        let (text, cursor) = (field.read(cx).value(), field.read(cx).cursor());
        cx.set_global(CaretMemo {
            field: field.downgrade(),
            text,
            cursor,
        });
    }
}

/// The placeholder name at the focused field's caret: the remembered caret when it was taken
/// in this field over the same text, else the live one. The remembered caret is used once.
pub fn caret_name(window: &Window, cx: &mut App) -> Option<String> {
    let field = crate::percent_codec::focused_field(window, cx)?;
    let memo = cx
        .try_global::<CaretMemo>()
        .filter(|m| m.field.upgrade().as_ref() == Some(&field) && m.text == field.read(cx).value());
    let cursor = match memo {
        Some(m) => m.cursor,
        None => field.read(cx).cursor(),
    };
    // One palette opening, one use: a later run reads the live caret.
    if cx.has_global::<CaretMemo>() {
        cx.remove_global::<CaretMemo>();
    }
    name_at(&field.read(cx).value(), cursor)
}

/// Every placeholder in `text`, classified against `vars`.
pub fn tokens(text: &str, vars: &VariableSet) -> Vec<Token> {
    placeholders(text)
        .into_iter()
        .map(|(range, name)| {
            // A valid prompt is asked for on send, so no scope's value applies to it.
            if prompt_label(name).is_some() {
                let prompt = TipLine {
                    text: PROMPT_TIP.to_owned(),
                    shadowed: false,
                };
                return Token::new(range, VarKind::Prompt, vec![prompt]);
            }
            // One lookup gives the winner and every scope it shadows, highest first.
            let layers = vars.layers(name);
            let kind = match layers.first().map(ScopedVariable::scope) {
                None => VarKind::Undefined,
                Some(VarScope::Dynamic) => VarKind::Dynamic,
                Some(_) => VarKind::Defined,
            };
            let mut lines: Vec<TipLine> = layers
                .iter()
                .map(|v| TipLine {
                    text: scope_line(v.scope(), v.value(), v.is_secret()),
                    shadowed: v.is_shadowed(),
                })
                .collect();
            if lines.is_empty() {
                lines.push(TipLine {
                    text: tooltip(None),
                    shadowed: false,
                });
            }
            Token::new(range, kind, lines)
        })
        .collect()
}

/// The label for a scope in a tooltip.
pub fn scope_label(scope: VarScope) -> &'static str {
    match scope {
        VarScope::Collection => "Collection",
        VarScope::Environment => "Environment",
        VarScope::GlobalEnvironment => "Global environment",
        VarScope::Folder => "Folder",
        VarScope::Request => "Request",
        VarScope::IterationData => "Iteration data",
        VarScope::Runtime => "Runtime",
        VarScope::ProcessEnv => "process.env",
        VarScope::Dynamic => "Dynamic",
        VarScope::OAuth2 => "OAuth 2.0",
        _ => "Variable",
    }
}

/// A placeholder's tooltip: scope and value, dots for a secret, or why it fails.
pub fn tooltip(info: Option<&VariableInfo>) -> String {
    match info {
        None => "Undefined variable".to_owned(),
        Some(i) => scope_line(i.scope(), i.value(), i.is_secret()),
    }
}

/// One definition's line: its scope and value, cut to [`TIP_VALUE_CHARS`], dots for a secret.
fn scope_line(scope: VarScope, value: Option<&str>, secret: bool) -> String {
    let label = scope_label(scope);
    if scope == VarScope::Dynamic {
        return format!("{label} · new value on each send");
    }
    if secret {
        return format!("{label} · {SECRET_DOTS}");
    }
    let value = value.unwrap_or_default();
    if value.is_empty() {
        return format!("{label} · (empty)");
    }
    let mut shown: String = value.chars().take(TIP_VALUE_CHARS).collect();
    if value.chars().count() > TIP_VALUE_CHARS {
        shown.push('…');
    }
    format!("{label} · {shown}")
}

/// Where a [`VarField`] reads its text and geometry.
#[derive(Clone)]
pub enum Source {
    /// A single-line input.
    Input(Entity<InputState>),
    /// A code editor.
    Editor(Entity<EditorState>),
}

/// The tokens last computed for one field, kept until its text, its variable set or the
/// set's runtime revision changes, so frames and mouse moves do not re-resolve them.
struct TokenCache {
    text: SharedString,
    vars: Arc<VariableSet>,
    revision: u64,
    tokens: Rc<[Token]>,
}

/// Per-field state: the hovered token and the token cache.
#[derive(Default)]
struct FieldState {
    hovered: Option<Token>,
    cache: Option<TokenCache>,
}

/// The tokens of `text` against `vars`, from `state`'s cache when it is still fresh.
fn cached_tokens(
    state: &Entity<FieldState>,
    text: &SharedString,
    vars: &Arc<VariableSet>,
    cx: &mut App,
) -> Rc<[Token]> {
    let revision = vars.revision();
    if let Some(c) = &state.read(cx).cache
        && c.text == *text
        && Arc::ptr_eq(&c.vars, vars)
        && c.revision == revision
    {
        return Rc::clone(&c.tokens);
    }
    let found: Rc<[Token]> = tokens(text, vars).into();
    state.update(cx, |s, _| {
        s.cache = Some(TokenCache {
            text: text.clone(),
            vars: Arc::clone(vars),
            revision,
            tokens: Rc::clone(&found),
        })
    });
    found
}

impl Source {
    pub(crate) fn text(&self, cx: &App) -> SharedString {
        match self {
            Source::Input(s) => s.read(cx).value(),
            Source::Editor(s) => s.read(cx).value(),
        }
    }

    /// The cursor while the field has focus and nothing selected.
    pub(crate) fn caret(&self, window: &Window, cx: &App) -> Option<usize> {
        let (focus, selected) = match self {
            Source::Input(s) => (s.focus_handle(cx), s.read(cx).selected_range()),
            Source::Editor(s) => (s.focus_handle(cx), s.read(cx).selected_range()),
        };
        (focus.is_focused(window) && selected.is_empty()).then_some(selected.end)
    }

    /// Replace `range` with `text` as one undoable edit, then put the cursor at `cursor`.
    pub(crate) fn edit(
        &self,
        range: Range<usize>,
        text: String,
        cursor: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        match self {
            Source::Input(s) => s.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
                s.set_selected_range(cursor..cursor, cx);
            }),
            Source::Editor(s) => s.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
                s.set_selected_range(cursor..cursor, cx);
            }),
        }
    }

    /// Whether the field draws dots in place of its text; a code editor never does.
    pub(crate) fn masked(&self, cx: &App) -> bool {
        match self {
            Source::Input(s) => s.read(cx).presentation().is_masked(),
            Source::Editor(_) => false,
        }
    }

    pub(crate) fn bounds(&self, range: &Range<usize>, cx: &App) -> Option<Bounds<Pixels>> {
        match self {
            Source::Input(s) => s.read(cx).range_to_bounds(range),
            Source::Editor(s) => s.read(cx).range_to_bounds(range),
        }
    }
}

/// A text field wrapped so its placeholders are tinted and explained on hover. Without
/// variables, or while it is masked, it is the field alone. Hit testing reads the same bounds
/// the tint uses, and the hover listeners take only a non-blocking hitbox, so clicks and drags
/// reach the field.
#[derive(IntoElement)]
pub struct VarField {
    id: ElementId,
    source: Source,
    field: AnyElement,
    vars: Option<Arc<VariableSet>>,
    tint_only: bool,
    hints: Option<Hint>,
    style: StyleRefinement,
}

impl VarField {
    /// A single-line field; its tints are painted over the text.
    pub fn new(
        id: impl Into<ElementId>,
        state: &Entity<InputState>,
        field: impl IntoElement,
        vars: Option<Arc<VariableSet>>,
    ) -> Self {
        Self::with(id, Source::Input(state.clone()), field, vars)
    }

    /// A code editor; it paints its own tints as range decorations, so only hover is added.
    pub fn editor(
        id: impl Into<ElementId>,
        state: &Entity<EditorState>,
        field: impl IntoElement,
        vars: Option<Arc<VariableSet>>,
    ) -> Self {
        Self::with(id, Source::Editor(state.clone()), field, vars)
    }

    fn with(
        id: impl Into<ElementId>,
        source: Source,
        field: impl IntoElement,
        vars: Option<Arc<VariableSet>>,
    ) -> Self {
        VarField {
            id: id.into(),
            source,
            field: field.into_any_element(),
            vars,
            tint_only: false,
            hints: None,
            style: StyleRefinement::default(),
        }
    }

    /// Offers header names or values for the text typed, unless a `{{` is open at the cursor.
    pub fn hints(mut self, hints: Option<Hint>) -> Self {
        self.hints = hints;
        self
    }

    /// Paints the tints only: no hover tooltip and no completion list.
    pub fn tint_only(mut self) -> Self {
        self.tint_only = true;
        self
    }
}

impl Styled for VarField {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for VarField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut root = div().id(self.id.clone()).relative();
        *root.style() = self.style;
        // A masked field is the field alone: a tint, a tooltip or a list would describe
        // the text its dots hide.
        let shown = !self.source.masked(cx);
        let vars = self.vars.filter(|_| shown);
        let hints = self.hints.filter(|_| shown);
        let Some(vars) = vars else {
            let root = match &hints {
                Some(hint) => {
                    var_complete::attach_hints(root, &self.id, &self.source, hint, window, cx).0
                }
                None => root,
            };
            return root.child(self.field);
        };
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| FieldState::default());
        let text = self.source.text(cx);
        let found = cached_tokens(&state, &text, &vars, cx);
        let tinted = Rc::clone(&found);
        let fills = match &self.source {
            Source::Input(input) => {
                let input = input.clone();
                Some(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, cx| {
                            let clip = input.read(cx).input_bounds();
                            window.with_content_mask(
                                Some(ContentMask { bounds: clip }),
                                |window| {
                                    for t in tinted.iter() {
                                        if let Some(b) = input.read(cx).range_to_bounds(&t.range) {
                                            let color = var_tint(t.kind, cx);
                                            window.paint_quad(
                                                fill(b, color).corner_radii(style::RADIUS),
                                            );
                                        }
                                    }
                                },
                            );
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            }
            Source::Editor(_) => None,
        };
        // A tint-only field shows its references without explaining or completing them.
        if self.tint_only {
            return root.child(self.field).children(fills);
        }
        let (root, listing) = var_complete::attach(root, &self.id, &self.source, &vars, window, cx);
        // A header list never shows with the variable list: `{{` at the cursor closes it.
        let (root, hinting) = match &hints {
            Some(hint) => {
                var_complete::attach_hints(root, &self.id, &self.source, hint, window, cx)
            }
            None => (root, false),
        };
        // A hovered token the text no longer holds is gone; drop its tooltip. The list,
        // while it shows, replaces the tooltip.
        let tip = state
            .read(cx)
            .hovered
            .clone()
            .filter(|t| !listing && !hinting && found.contains(t))
            .and_then(|t| Some((self.source.bounds(&t.range, cx)?, t)));
        let source = self.source.clone();
        let hit_vars = Arc::clone(&vars);
        let on_move = {
            let state = state.clone();
            move |e: &MouseMoveEvent, _: &mut Window, cx: &mut App| {
                let text = source.text(cx);
                let found = cached_tokens(&state, &text, &hit_vars, cx);
                let hit = found
                    .iter()
                    .find(|t| {
                        source
                            .bounds(&t.range, cx)
                            .is_some_and(|b| b.contains(&e.position))
                    })
                    .cloned();
                if state.read(cx).hovered != hit {
                    state.update(cx, |s, cx| {
                        s.hovered = hit;
                        cx.notify();
                    });
                }
            }
        };
        let on_hover = {
            let state = state.clone();
            move |inside: &bool, _: &mut Window, cx: &mut App| {
                if !inside && state.read(cx).hovered.is_some() {
                    state.update(cx, |s, cx| {
                        s.hovered = None;
                        cx.notify();
                    });
                }
            }
        };
        root.on_mouse_move(on_move)
            .on_hover(on_hover)
            .child(self.field)
            .children(fills)
            .when_some(tip, |d, (bounds, token)| {
                let muted = cx.theme().muted_foreground;
                let lines = token.lines.into_iter().enumerate().map(move |(i, line)| {
                    div()
                        .id(("var-tooltip-line", i))
                        .test_support()
                        .aria_label(line.label())
                        .when(line.shadowed, |d| d.line_through().text_color(muted))
                        .child(line.text)
                });
                d.child(deferred(
                    anchored()
                        .position(bounds.bottom_left())
                        .snap_to_window()
                        .child(
                            div()
                                .id("var-tooltip")
                                .test_support()
                                .aria_label(SharedString::from(token.tip))
                                .flex()
                                .flex_col()
                                .max_w(style::VAR_TIP_MAX_WIDTH)
                                .px(style::SPACE_2)
                                .py(style::SPACE_1)
                                .rounded(style::POPOVER_RADIUS)
                                .border_1()
                                .border_color(cx.theme().border)
                                .bg(cx.theme().popover)
                                .text_color(cx.theme().popover_foreground)
                                .text_size(style::TEXT_SMALL)
                                .children(lines),
                        ),
                ))
            })
    }
}
