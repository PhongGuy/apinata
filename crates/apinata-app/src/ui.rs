//! Small presentational primitives composed from the kit's components: method tags,
//! status pills, the unsaved dot, icon buttons, segmented choices, checkboxes, form rows, count
//! badges, empty states and overflow menus for tab strips.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::AsKeystroke as _;
use gpui_kit::EntityInputHandler as _;
use gpui_kit::Focusable as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{DiagnosticColors, InputEditorStyle};
use gpui_kit::base::{
    Checkbox as BaseCheckbox, CheckboxIndicator, Placement, Radio as BaseRadio, TooltipPositioner,
};
use gpui_kit::component::Colorize as _;
use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{AlertDialog, Dialog};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::select::{Select, SelectDelegate, SelectItem, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, ThemeStyled as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, Anchor, AnyElement, App, AppContext as _, BorderStyle, Bounds, BoxShadow, ClickEvent,
    Context, Corners, Div, ElementId, Entity, FocusHandle, FontFeatures, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyContext, KeyDownEvent, Keystroke, ListState,
    MouseButton, ParentElement as _, Pixels, Rems, Render, RenderOnce, ScrollEvent, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    Window, actions, canvas, div, fill, linear_color_stop, linear_gradient, outline, px, relative,
    svg, transparent_black,
};

use crate::app::AppState;
use crate::git_status::GitChange;
use crate::keymap::SHELL_CONTEXT;
pub use crate::kv_grid::{KvCell, KvView, kv_view};
use crate::notice_log::{NoticeAction, SharedAction};
use crate::settings;
use crate::style::{
    CHECKBOX_SIZE, DIALOG_CLOSE_INSET, DIALOG_FOOTER_GAP, DIALOG_PADDING, DISABLED_OPACITY, DOT,
    FOCUS_RING_ROOM, FORM_LABEL_LINE_HEIGHT, FORM_LABEL_WIDTH, FORM_STACK_WIDTH, INPUT_HEIGHT,
    METHOD_COLUMN, PREFS_LABEL_WIDTH, PREFS_STACK_WIDTH, RADIUS, SELECT_CHEVRON, SELECT_MAX_WIDTH,
    SPACE_0, SPACE_1, SPACE_2, SPACE_3, SPACE_5, STRIP_FADE_WIDTH, TAB_LINE_HEIGHT, TEXT_CONTROL,
    TEXT_SMALL, TEXT_UI, resolve, strip_button, strip_cap, tab_size, tab_strip_height,
};
use crate::theme::{self, SelectedStyle, Status, selected_look};
use crate::zoom;

mod icon_button;

pub use icon_button::{IconButton, hush_tip, tip_id};

/// The four-character-or-shorter label for an HTTP method, case-insensitive. Known
/// methods get their usual abbreviation; anything else keeps its first four characters, with
/// hidden characters marked.
/// A gRPC request's kind label keeps its own casing.
pub fn short_method(method: &str) -> SharedString {
    if method == "gRPC" {
        return method.to_owned().into();
    }
    let upper = method.to_uppercase();
    match upper.as_str() {
        "GET" | "POST" | "PUT" | "HEAD" => upper.into(),
        "PATCH" => "PTCH".into(),
        "DELETE" => "DEL".into(),
        "OPTIONS" => "OPT".into(),
        "QUERY" => "QURY".into(),
        // A method of the file's own; the tag only draws and announces it.
        _ => display_safe(upper.chars().take(4).collect()).into(),
    }
}

/// `text` with every backtick turned into a straight double quote, so a name that core
/// messages fence in backticks reads as a quoted name on screen.
pub fn plain_quotes(text: &str) -> String {
    text.replace('`', "\"")
}

/// Ends the typing run of `input`'s own undo, so a later keystroke undoes apart from earlier
/// ones (at a save or a reload). A selection already ended the run and is left alone, and so
/// is an open IME composition: its commit is an undo step of its own, and unselecting would
/// move the caret inside it.
pub fn end_input_run(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| {
        if s.selected_range().is_empty() && s.marked_text_range(window, cx).is_none() {
            s.unselect(window, cx);
        }
    });
}

/// [`end_input_run`] for a code editor.
pub fn end_editor_run(editor: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
    editor.update(cx, |s, cx| {
        if s.selected_range().is_empty() && s.marked_text_range(window, cx).is_none() {
            s.unselect(window, cx);
        }
    });
}

/// `text` as it is drawn and announced outside an editable field, with each hidden or
/// direction-changing character marked; text with none comes back as it was.
pub fn display_safe(text: String) -> String {
    match apinata_core::display_safe(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(shown) => shown,
    }
}

/// As [`display_safe`] for text that is already shared; unmarked text keeps its allocation.
pub fn display_safe_shared(text: impl Into<SharedString>) -> SharedString {
    let text: SharedString = text.into();
    match apinata_core::display_safe(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(shown) => shown.into(),
    }
}

/// Text marked as [`display_safe`] marks it, with the way from a byte offset in the raw text
/// to the same character in the marked one, so ranges found in the raw text still fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedText {
    text: SharedString,
    // Each marked character's raw offset and how many bytes its mark is longer, in text order.
    shifts: Vec<(usize, isize)>,
}

impl MarkedText {
    /// Marks `raw`; text with nothing to mark keeps its allocation.
    pub fn new(raw: impl Into<SharedString>) -> MarkedText {
        let raw: SharedString = raw.into();
        let Cow::Owned(shown) = apinata_core::display_safe(&raw) else {
            return MarkedText {
                text: raw,
                shifts: Vec::new(),
            };
        };
        // A mark replaces one character with one, so both texts are walked in step.
        let shifts = (raw.char_indices().zip(shown.chars()))
            .filter(|((_, c), s)| c != s)
            .map(|((at, c), s)| (at, s.len_utf8() as isize - c.len_utf8() as isize))
            .collect();
        MarkedText {
            text: shown.into(),
            shifts,
        }
    }

    /// As [`MarkedText::new`] for text that sits between `lead` and `trail` in its source, so
    /// a joiner at either end is judged as it is there: kept after a letter of a script that
    /// needs it, or before a picture it joins.
    pub fn between(lead: &str, raw: &str, trail: &str) -> MarkedText {
        let (cut, end) = (lead.len(), lead.len() + raw.len());
        let whole = MarkedText::new(format!("{lead}{raw}{trail}"));
        // The lead and trail go again with any marks they got; offsets move back by the lead.
        MarkedText {
            text: whole.text[whole.at(cut)..whole.at(end)].to_owned().into(),
            shifts: (whole.shifts.iter())
                .filter(|(at, _)| (cut..end).contains(at))
                .map(|(at, by)| (at - cut, *by))
                .collect(),
        }
    }

    /// The marked text.
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Where byte offset `raw` of the raw text lies in the marked text.
    pub fn at(&self, raw: usize) -> usize {
        let before = self.shifts.partition_point(|(at, _)| *at < raw);
        let shift: isize = self.shifts[..before].iter().map(|(_, by)| by).sum();
        raw.saturating_add_signed(shift).min(self.text.len())
    }

    /// `range` of the raw text as the same characters of the marked text.
    pub fn range(&self, range: &Range<usize>) -> Range<usize> {
        self.at(range.start)..self.at(range.end)
    }
}

/// Shows the model's `text` in `input`, replacing its value only when they differ. An open IME
/// composition is typing in progress, so it is kept while the text around it is `text`.
pub fn sync_input_text(input: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| {
        if committed_text(&s.value(), s.marked_text_range(window, cx)) != text {
            s.set_value(text.to_string(), window, cx);
        }
    });
}

/// Drops what `input` could undo or redo and keeps its text, so a secret typed before this
/// point stays gone. The caret moves to the end.
pub fn forget_undo(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| s.set_value(s.value(), window, cx));
}

/// [`sync_input_text`], returning the text the box then holds: a single-line box drops the line
/// breaks and tabs of `text`, so it can differ.
pub fn fill_input(
    input: &Entity<InputState>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) -> String {
    sync_input_text(input, text, window, cx);
    input.update(cx, |s, cx| {
        committed_text(&s.value(), s.marked_text_range(window, cx)).into_owned()
    })
}

/// [`sync_input_text`] for a code editor.
pub fn sync_editor_text(
    editor: &Entity<EditorState>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |s, cx| {
        if committed_text(&s.value(), s.marked_text_range(window, cx)) != text {
            s.set_value(text.to_string(), window, cx);
        }
    });
}

/// `value` without the IME composition at `marked`, a UTF-16 range as the input handler gives
/// it. A range that does not fit `value` leaves it whole.
pub fn committed_text(value: &str, marked: Option<std::ops::Range<usize>>) -> Cow<'_, str> {
    let Some(marked) = marked.filter(|m| !m.is_empty()) else {
        return Cow::Borrowed(value);
    };
    // The kit counts in UTF-16 units; slicing needs byte offsets.
    let byte_at = |utf16: usize| {
        let mut units = 0;
        for (byte, ch) in value.char_indices() {
            if units == utf16 {
                return Some(byte);
            }
            units += ch.len_utf16();
        }
        (units == utf16).then_some(value.len())
    };
    match (byte_at(marked.start), byte_at(marked.end)) {
        (Some(start), Some(end)) if start <= end => {
            Cow::Owned(format!("{}{}", &value[..start], &value[end..]))
        }
        _ => Cow::Borrowed(value),
    }
}

/// `input` locked or not. A locked input is read-only in every theme, so a click focuses it,
/// the ring shows and its text selects and copies; the kit dims only a disabled one. Standard
/// themes dim the text through [`locked_text_color`] until it is focused. While focused it carries a lock icon,
/// since the kit cannot hide the caret of a focused read-only input.
pub fn lock_input(
    input: Input,
    state: &Entity<InputState>,
    locked: bool,
    window: &Window,
    cx: &App,
) -> Input {
    // A selection exists only while focused, so a focused input draws the full foreground
    // and muted text is never painted on the selection.
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let text = if focused {
        locked.then(|| cx.theme().foreground)
    } else {
        locked_text_color(locked, cx)
    };
    let input = input
        .readonly(locked)
        .when_some(text, |input, color| input.text_color(color));
    with_lock_hint(with_input_menu(input, state), state, locked, window, cx)
}

/// A [`lock_input`] with `trailing` in its one suffix slot, ahead of the lock icon that slot
/// holds while the input is locked and focused.
pub fn with_trailing(
    input: Input,
    state: &Entity<InputState>,
    locked: bool,
    trailing: Option<AnyElement>,
    window: &Window,
    cx: &App,
) -> Input {
    let Some(trailing) = trailing else {
        return input;
    };
    let focused = locked && state.read(cx).focus_handle(cx).is_focused(window);
    let lock = focused.then(|| lock_hint(state, cx));
    input.suffix(suffix_row([Some(trailing), lock].into_iter().flatten()))
}

/// `input` with its right-click menu built at open time: the kit's editing entries plus
/// Percent-encode and Percent-decode where the field allows them.
pub fn with_input_menu(input: Input, state: &Entity<InputState>) -> Input {
    let state = state.downgrade();
    input.context_menu(move |menu, _, cx| match state.upgrade() {
        Some(state) => crate::percent_codec::input_menu(menu, state.read(cx), cx),
        None => menu,
    })
}

/// Whether the active theme is a high-contrast one, where disabled controls cannot dim and
/// carry the muted foreground instead, with an edge no heavier than the enabled one's.
fn full_strength(cx: &App) -> bool {
    crate::theme::disabled_text_alpha(cx.theme().theme_name()) >= 1.0
}

/// The text colour a disabled button takes over the kit's own, or `None` to keep the kit's,
/// which fades the enabled look by half. The high-contrast themes need `muted_foreground` at
/// full strength to reach 4.5:1.
pub fn disabled_button_text(theme: &gpui_kit::component::Theme) -> Option<Hsla> {
    (crate::theme::disabled_text_alpha(theme.theme_name()) >= 1.0).then_some(theme.muted_foreground)
}

/// A button that can be marked selected with a label and fill the contrast test measures.
pub trait ChooseButton: Sized {
    /// `self` selected or not; while selected it draws [`selected_look`] for `style`, which
    /// is the only way a view marks a button selected.
    fn choose(self, selected: bool, style: SelectedStyle, cx: &App) -> Self {
        self.chosen(selected, selected_look(cx.theme(), style))
    }

    /// `self` selected or not, drawing `look` (a [`selected_look`] result) while selected.
    fn chosen(self, selected: bool, look: (Hsla, Hsla)) -> Self;

    /// `self` as an on/off button, announced as pressed while `on`: outlined in
    /// [`theme::toggle_edge`] with no fill while off, and filled with the
    /// [`SelectedStyle::Toggle`] look inside the accent edge while on.
    fn toggle(self, on: bool, cx: &App) -> Self;

    /// `self` as the way to a view that stays on screen, announced as pressed and drawn in the
    /// [`SelectedStyle::Ghost`] look while the view is `shown`.
    fn view_shown(self, shown: bool, cx: &App) -> Self;
}

impl ChooseButton for Button {
    fn chosen(self, selected: bool, (text, fill): (Hsla, Hsla)) -> Self {
        self.selected(selected)
            .when(selected, |b| b.text_color(text).bg(fill))
    }

    fn toggle(self, on: bool, cx: &App) -> Self {
        // An outlined default button keeps its edge colour on hover, unlike a ghost one whose
        // hover clears the border. The kit replays these colours inside its selected state.
        let edge = theme::toggle_edge(cx.theme(), on);
        self.with_variant(ButtonVariant::Default)
            .outline()
            .toggled(on)
            .border_color(edge)
            .when(!on, |b| b.bg(cx.theme().transparent))
            .choose(on, SelectedStyle::Toggle, cx)
    }

    fn view_shown(self, shown: bool, cx: &App) -> Self {
        self.toggled(shown).choose(shown, SelectedStyle::Ghost, cx)
    }
}

/// The edge a disabled control takes in High Contrast: `input` leaned toward the page, which
/// keeps 3:1 there yet stays lighter than the enabled edge.
pub fn disabled_edge(cx: &App) -> Hsla {
    let t = cx.theme();
    t.input.blend(t.background.opacity(0.25))
}

/// A button that can be disabled without the kit's faded label.
pub trait LockButton: Sized {
    /// `self` disabled or not, with [`disabled_button_text`] and, in High Contrast, the
    /// [`disabled_edge`] colour applied while it is disabled. The `locked` marker child it adds
    /// then makes a locked Small or Large icon-only button widen, since the kit sizes one square
    /// only without children.
    fn lock(self, disabled: bool, cx: &App) -> Self;

    /// [`LockButton::lock`] for a primary button: while disabled in High Contrast it also draws
    /// a faint fill and a 1px inset edge in the [`disabled_edge`] colour.
    fn lock_filled(self, disabled: bool, cx: &App) -> Self;
}

/// How much of the primary colour a disabled primary button keeps in High Contrast. The kit
/// keeps half, on which the muted label would fall under 4.5:1.
const DISABLED_FILL: f32 = 0.15;

impl LockButton for Button {
    fn lock(self, disabled: bool, cx: &App) -> Self {
        let text = disabled.then(|| disabled_button_text(cx.theme())).flatten();
        // Only the colour changes; variants the kit draws borderless stay without an edge.
        self.disabled(disabled)
            .when_some(text, |button, color| {
                button.text_color(color).border_color(disabled_edge(cx))
            })
            .when(disabled, |button| button.child(LockedMarker::new()))
    }

    fn lock_filled(self, disabled: bool, cx: &App) -> Self {
        // An inset shadow outlines the fill without a border width, so the layout never shifts.
        let edged = disabled && full_strength(cx);
        self.lock(disabled, cx).when(edged, |button| {
            let edge = BoxShadow::new(px(0.), px(0.), disabled_edge(cx))
                .spread_radius(px(1.))
                .inset();
            button
                .bg(cx.theme().button_primary.opacity(DISABLED_FILL))
                .shadow(vec![edge])
        })
    }
}

/// An out-of-flow child, id `locked`, covering a locked button: the kit's button reports no
/// disabled flag, so this marker carries it for snapshots and the pilot tree.
struct LockedMarker(Stateful<Div>);

impl LockedMarker {
    fn new() -> gpui_kit::base::ObservedElement<Self> {
        LockedMarker(div().id("locked").absolute().top_0().left_0().size_full()).test_support()
    }
}

impl gpui_kit::Element for LockedMarker {
    type RequestLayoutState = <Stateful<Div> as gpui_kit::Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as gpui_kit::Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        gpui_kit::Element::id(&self.0)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        gpui_kit::Element::source_location(&self.0)
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.0.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector, bounds, layout, prepaint, window, cx)
    }

    fn write_a11y_info(&self, node: &mut gpui_kit::accesskit::Node) {
        gpui_kit::Element::write_a11y_info(&self.0, node);
        node.set_disabled();
    }
}

impl gpui_kit::InteractiveElement for LockedMarker {
    fn interactivity(&mut self) -> &mut gpui_kit::Interactivity {
        self.0.interactivity()
    }
}

/// `textarea` locked or not, like [`lock_input`]: read-only in every theme, so a click focuses
/// it, the ring shows and its text selects, with muted text while unfocused and the full
/// foreground while focused. The kit's textarea takes no suffix, so it carries no lock icon.
pub fn lock_textarea(
    textarea: Textarea,
    state: &Entity<TextareaState>,
    locked: bool,
    window: &Window,
    cx: &App,
) -> Textarea {
    // Muted text never sits on a selection, which exists only while focused.
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let text = if focused {
        locked.then(|| cx.theme().foreground)
    } else {
        locked_text_color(locked, cx)
    };
    textarea
        .readonly(locked)
        .when_some(text, |t, color| t.text_color(color))
}

/// `input` read-only in every theme when `locked`, for a value that must keep reading as
/// normal text. It carries the same lock icon as [`lock_input`] while focused.
pub fn readonly_input(
    input: Input,
    state: &Entity<InputState>,
    locked: bool,
    window: &Window,
    cx: &App,
) -> Input {
    with_lock_hint(input.readonly(locked), state, locked, window, cx)
}

fn with_lock_hint(
    input: Input,
    state: &Entity<InputState>,
    locked: bool,
    window: &Window,
    cx: &App,
) -> Input {
    let focused = locked && state.read(cx).focus_handle(cx).is_focused(window);
    input.when(focused, |input| input.suffix(lock_hint(state, cx)))
}

/// Several trailing elements as the one a kit input's suffix slot takes.
pub(crate) fn suffix_row(parts: impl IntoIterator<Item = AnyElement>) -> impl IntoElement {
    h_flex().flex_none().items_center().gap_1().children(parts)
}

thread_local! {
    /// How many times each field's caret has been hidden, by the field state's entity id.
    static HIDDEN_CARETS: RefCell<HashMap<gpui_kit::EntityId, usize>> = RefCell::default();
}

/// How many frames have hidden the caret of the field whose state is `id`, on this thread.
/// Tests use it because the harness cannot see paint.
pub fn hidden_caret_frames(id: gpui_kit::EntityId) -> usize {
    HIDDEN_CARETS.with(|h| h.borrow().get(&id).copied().unwrap_or(0))
}

// The kit draws a caret in every focused field it does not disable, readonly or not, and
// re-projects its style from the theme each render. Laying the same style with a clear caret
// in prepaint, after that projection and before paint, hides it for this frame only.
fn hidden_caret_style(id: gpui_kit::EntityId, cx: &App) -> InputEditorStyle {
    HIDDEN_CARETS.with(|h| *h.borrow_mut().entry(id).or_default() += 1);
    InputEditorStyle {
        caret: transparent_black(),
        ..kit_editor_style(cx)
    }
}

// A copy of the style gpui-component's `Input` projects onto its state (src/input/input.rs,
// its render), with the app's fold icon; re-diff it against that file on each gpui-kit bump.
#[expect(
    clippy::disallowed_methods,
    reason = "the kit draws the fold icon and gives it no name to show"
)]
pub(crate) fn kit_editor_style(cx: &App) -> InputEditorStyle {
    let theme = cx.theme();
    // The fold icon is drawn by the kit without an `App`, so its folded look is read here.
    let fold = selected_look(theme, SelectedStyle::Ghost);
    let style = &theme.highlight_theme.style;
    InputEditorStyle {
        foreground: theme.foreground,
        muted_foreground: theme.muted_foreground,
        background: style
            .editor_background
            .unwrap_or_else(|| theme.input_background()),
        border: theme.border,
        selection: theme.selection,
        caret: theme.caret,
        diagnostics: DiagnosticColors {
            error: style.status.error(cx),
            warning: style.status.warning(cx),
            info: style.status.info(cx),
            hint: style.status.hint(cx),
        },
        highlight_styles: Arc::<gpui_kit::component::highlighter::HighlightTheme>::clone(
            &theme.highlight_theme,
        ),
        editor_invisible: style.editor_invisible,
        editor_active_line: style.editor_active_line,
        editor_gutter_background: style.editor_gutter_background,
        fold_icon_renderer: Some(Rc::new(move |ix, is_folded| {
            Button::new(("fold-icon", ix))
                .ghost()
                .icon(if is_folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall()
                .rounded(ButtonRounded::Small)
                .size(crate::style::FOLD_ICON)
                .chosen(is_folded, fold)
                .into_any_element()
        })),
    }
}

/// The lock icon's colour: full foreground, so it clears 3:1 on the locked fill in every theme.
pub fn lock_hint_color(cx: &App) -> Hsla {
    cx.theme().foreground
}

/// The text colour a locked input takes: `muted_foreground` in every theme, `None` (the
/// theme's own) when unlocked.
pub fn locked_text_color(locked: bool, cx: &App) -> Option<Hsla> {
    locked.then(|| cx.theme().muted_foreground)
}

/// The lock icon a focused locked input shows; tests find it by `("lock-hint", state id)`.
/// It also hides the input's caret, as it is drawn exactly while the field is focused and locked.
pub(crate) fn lock_hint(state: &Entity<InputState>, cx: &App) -> AnyElement {
    let state = state.clone();
    div()
        .id(("lock-hint", state.entity_id()))
        .test_support()
        .flex_none()
        .child(
            svg()
                .path(IconName::Lock.path())
                .size_3()
                .text_color(lock_hint_color(cx)),
        )
        .child(
            canvas(
                move |_, _, cx| {
                    let style = hidden_caret_style(state.entity_id(), cx);
                    state.update(cx, |s, _| s.set_editor_style(style));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0(),
        )
        .into_any_element()
}

/// A table cell's input: small, monospace, on the [`field_fill`], so every key-value, assertion
/// and environment cell looks the same. Callers add the id and width.
pub fn table_input(input: &Entity<InputState>, disabled: bool, window: &Window, cx: &App) -> Input {
    lock_input(Input::new(input).small(), input, disabled, window, cx)
        .bg(field_fill(disabled, cx))
        .font_family(cx.theme().mono_font_family.clone())
}

/// Lets a press in the padding around `state`'s text act as a press on the text. The kit's
/// input takes mouse-downs only on the text element, so the frame's padding would otherwise
/// focus the frame instead (no caret, no drag, no word select). A press outside the text is
/// replayed, clamped just inside it. The replay is deferred, so it lands after the kit's own
/// handler whatever order the listeners ran in.
pub fn forward_padding_press(cell: Div, state: &Entity<InputState>) -> Div {
    let state = state.clone();
    cell.on_mouse_down(MouseButton::Left, move |e, window, cx| {
        replay_padding_press(&state, e, window, cx, None)
    })
}

/// Pointer events that arrived between a press and its deferred replay.
#[derive(Default)]
struct Held {
    pending: bool,
    last_move: Option<gpui_kit::MouseMoveEvent>,
    up: Option<gpui_kit::MouseUpEvent>,
}

/// Replays `e` just inside `state`'s text when it landed outside the text.
fn replay_padding_press(
    state: &Entity<InputState>,
    e: &gpui_kit::MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
    held: Option<&std::rc::Rc<std::cell::RefCell<Held>>>,
) {
    use gpui_kit::InputEvent as _;
    let text = state.read(cx).input_bounds();
    if text.size.width <= px(2.) || text.contains(&e.position) {
        return;
    }
    let mut replay = e.clone();
    replay.position.x = e
        .position
        .x
        .clamp(text.left() + px(1.), text.right() - px(1.));
    replay.position.y = e
        .position
        .y
        .clamp(text.top() + px(1.), text.bottom() - px(1.));
    if let Some(held) = held {
        *held.borrow_mut() = Held {
            pending: true,
            ..Held::default()
        };
    }
    let held = held.cloned();
    window.defer(cx, move |window, cx| {
        window.dispatch_event(replay.to_platform_input(), cx);
        // A driver that sends the drag back to back reached the kit before the replay set it
        // selecting; once the replay's focus has settled, replay the last held move and release.
        let Some(held) = held else { return };
        window.defer(cx, move |window, cx| {
            let Held { last_move, up, .. } = std::mem::take(&mut *held.borrow_mut());
            for event in [
                last_move.map(|m| m.to_platform_input()),
                up.map(|u| u.to_platform_input()),
            ]
            .into_iter()
            .flatten()
            {
                window.dispatch_event(event, cx);
            }
        });
    });
}

/// `input` with [`forward_padding_press`] applied across its whole frame. The wrapper is a
/// transparent element: it lends the input's layout as its own, so the sizing a caller put on
/// the input still decides how it lays out. Inputs outside table cells go through it. The kit's
/// vertical padding goes: it doesn't shrink with the zoom, and the text is centred without it.
pub fn padded_input(input: Input, state: &Entity<InputState>) -> PaddedInput {
    use gpui_kit::component::FocusableExt as _;
    let input = input.py_0();
    PaddedInput {
        ring: input.is_focus_ring_enabled(),
        child: input.into_any_element(),
        state: state.clone(),
    }
}

/// The kit's select over `state` without its vertical padding, which doesn't shrink with the zoom
/// and would hold the field open below about 70 %; the text is centred without it. Every select
/// the app draws is made here.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place that makes a select, as clippy.toml asks"
)]
pub fn select_field<D>(state: &Entity<SelectState<D>>) -> Select<D>
where
    D: SelectDelegate + 'static,
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    Select::new(state).py_0()
}

/// The danger-coloured CircleAlert that marks an invalid input at its trailing edge.
pub fn invalid_icon(id: ElementId, danger: Hsla) -> impl IntoElement {
    div().id(id).test_support().flex_none().child(
        svg()
            .path(IconName::CircleAlert.path())
            .size_3()
            .text_color(danger),
    )
}

/// `invalid_icon` that says why: the reason is its accessible name and its tooltip.
pub fn explained_invalid_icon(
    id: ElementId,
    danger: Hsla,
    reason: SharedString,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .aria_label(reason.clone())
        .flex_none()
        .tooltip(text_tooltip("invalid-reason-tooltip", reason))
        .child(
            svg()
                .path(IconName::CircleAlert.path())
                .size_3()
                .text_color(danger),
        )
}

/// A refused name's reason, floating just under its field: placed after the field in an
/// empty box, it anchors at the field's bottom edge and shifts no row below it.
pub fn field_refusal(
    id: &'static str,
    message: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    gpui_kit::deferred(
        gpui_kit::anchored().snap_to_window().child(
            refusal_bubble(id, message, cx)
                .max_w(crate::style::VAR_TIP_MAX_WIDTH)
                .test_support(),
        ),
    )
}

/// A refused name's reason as [`field_refusal`] draws it, but in the layout under its field:
/// it takes its column's width and wraps there, for a column too narrow to float it over.
pub fn field_refusal_in_column(
    id: &'static str,
    message: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    refusal_bubble(id, message, cx).w_full().test_support()
}

fn refusal_bubble(id: &'static str, message: SharedString, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .aria_label(message.clone())
        .px(crate::style::SPACE_2)
        .py(crate::style::SPACE_1)
        .rounded(crate::style::POPOVER_RADIUS)
        .border_1()
        .border_color(cx.theme().danger)
        .bg(cx.theme().popover)
        .text_color(cx.theme().danger)
        .text_size(crate::style::TEXT_SMALL)
        .child(message)
}

/// An `input` in `frame`, marked while it is invalid: a danger-coloured CircleAlert icon at
/// the input's trailing edge, focused or not, so the shape alone tells it from a valid input
/// in greyscale and the High Contrast themes. While it is also focused, a 2px danger ring
/// covers the frame. The icon is the input's suffix, present in both states so text never
/// shifts on a focus change. `frame` carries the caller's layout (width, border); tests find
/// the overlays by the two ids. A watched input's "+N hidden" badge, named after the ring,
/// sits ahead of the icon.
pub fn invalid_input(
    input: Input,
    frame: Div,
    state: &Entity<InputState>,
    invalid: bool,
    (ring_id, icon_id): (ElementId, ElementId),
    window: &Window,
    cx: &App,
) -> Div {
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let danger = cx.theme().danger;
    let icon = invalid.then(|| invalid_icon(icon_id, danger).into_any_element());
    let input = crate::hidden_tokens::with_unmarked_badge_beside(
        input,
        ring_id.clone(),
        state,
        icon,
        focused,
        cx,
    );
    frame
        .relative()
        .child(padded_input(input, state))
        .when(invalid && focused, |frame| {
            frame.child(danger_ring(ring_id, danger))
        })
}

/// Like [`invalid_input`], for a required input left blank: its danger ring shows whether
/// or not it is focused, so every blank field stands out at once.
pub fn missing_input(
    input: Input,
    frame: Div,
    state: &Entity<InputState>,
    missing: bool,
    (ring_id, icon_id): (ElementId, ElementId),
    window: &Window,
    cx: &App,
) -> Div {
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let danger = cx.theme().danger;
    let ring = ring_id.clone();
    invalid_input(input, frame, state, missing, (ring_id, icon_id), window, cx)
        .when(missing && !focused, |frame| {
            frame.child(danger_ring(ring, danger))
        })
}

/// A refused field's reason in small danger-coloured text, placed under the field by the
/// caller; it wraps in its column and reads as its own label.
pub fn field_error(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let text = text.into();
    div()
        .w_full()
        .whitespace_normal()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .text_size(TEXT_SMALL)
        .text_color(cx.theme().danger)
        .child(text)
        .into_any_element()
}

/// The 2px danger-coloured outline laid over an input's frame.
pub fn danger_ring(id: ElementId, danger: Hsla) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .absolute()
        .inset_0()
        .rounded(crate::style::RADIUS)
        .border_2()
        .border_color(danger)
}

/// The element [`padded_input`] returns.
pub struct PaddedInput {
    child: AnyElement,
    state: Entity<InputState>,
    /// Whether a pointer-focused input paints the accent ring over its own frame.
    ring: bool,
}

impl PaddedInput {
    /// For an input that draws no frame of its own (`appearance(false)`), whose wrapper
    /// shows focus instead.
    pub fn frameless(mut self) -> Self {
        self.ring = false;
        self
    }
}

impl gpui_kit::Element for PaddedInput {
    type RequestLayoutState = ();
    type PrepaintState = Option<gpui_kit::Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui_kit::Hitbox> {
        self.child.prepaint(window, cx);
        Some(window.insert_hitbox(bounds, gpui_kit::HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Option<gpui_kit::Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        if self.ring {
            let input = self.state.read(cx);
            let (focus, disabled) = (input.focus_handle(cx), input.presentation().is_disabled());
            paint_pointer_focus(bounds, &focus, disabled, window, cx);
        }
        let (Some(hitbox), state) = (hitbox.clone(), self.state.clone()) else {
            return;
        };
        let held = std::rc::Rc::new(std::cell::RefCell::new(Held::default()));
        window.on_mouse_event({
            let held = Rc::clone(&held);
            move |e: &gpui_kit::MouseMoveEvent, _, _, _| {
                let mut held = held.borrow_mut();
                if held.pending && e.pressed_button == Some(MouseButton::Left) {
                    held.last_move = Some(e.clone());
                }
            }
        });
        window.on_mouse_event({
            let held = Rc::clone(&held);
            move |e: &gpui_kit::MouseUpEvent, _, _, _| {
                let mut held = held.borrow_mut();
                if held.pending && e.button == MouseButton::Left {
                    held.up = Some(e.clone());
                }
            }
        });
        // Bubble listeners run last-registered first, so this one runs before the kit's own;
        // the deferred replay is what puts the forwarded press after it.
        window.on_mouse_event(move |e: &gpui_kit::MouseDownEvent, phase, window, cx| {
            if phase == gpui_kit::DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                replay_padding_press(&state, e, window, cx, Some(&held));
            }
        });
    }
}

/// `textarea` with the accent ring a pointer-focused input paints, as [`padded_input`] gives
/// an input. The wrapper lends the textarea its layout and adds no press handling: the kit
/// already takes presses in a textarea's padding.
pub fn ringed_textarea(textarea: Textarea, state: &Entity<TextareaState>) -> RingedField {
    RingedField {
        child: textarea.into_any_element(),
        source: RingSource::Textarea(state.clone()),
        by_key: false,
    }
}

/// The key context every [`ringed_editor`] wraps its editor in, where the keys that leave a
/// code editor bind.
pub const CODE_EDITOR_CONTEXT: &str = "CodeEditor";

actions!(
    apinata,
    [
        /// Moves focus out of a code editor to the next control, as Tab does elsewhere.
        FocusNextControl,
        /// Moves focus out of a code editor to the previous control.
        FocusPreviousControl
    ]
);

// Leaving goes through the kit root's own Tab actions, so a dialog's focus trap still holds;
// they are private to the kit, hence the lookup by name.
pub(crate) fn leave_editor(forward: bool, window: &mut Window, cx: &mut App) {
    let name = if forward {
        "root::Tab"
    } else {
        "root::TabPrev"
    };
    match cx.build_action(name, None) {
        Ok(action) => window.dispatch_action(action, cx),
        Err(_) if forward => window.focus_next(cx),
        Err(_) => window.focus_prev(cx),
    }
    // The dispatch is deferred, so the keystroke check has already seen focus unmoved.
    crate::focus_mode::key_moves_focus(window, cx);
}

/// `editor` with the 2px accent ring while it holds focus, by pointer and by key alike, since
/// the kit's editor draws no focus ring of its own. A disabled editor shows none; a readonly
/// one keeps it, as it still takes focus. The wrapper lends the editor its layout.
pub fn ringed_editor(editor: Editor, state: &Entity<EditorState>) -> RingedField {
    RingedField {
        // Code reads as typed: no ligature turns `-->` or `=>` into an arrow.
        child: editor
            .font_features(crate::body_view::code_font_features())
            .into_any_element(),
        source: RingSource::Editor(state.clone()),
        by_key: true,
    }
}

/// The state a ringed field reads its focus and disabled flag from at paint time.
enum RingSource {
    Textarea(Entity<TextareaState>),
    Editor(Entity<EditorState>),
}

/// The paint-only element [`ringed_textarea`] and [`ringed_editor`] return: it adds no layout
/// node, so the ring costs no relayout as focus moves.
pub struct RingedField {
    child: AnyElement,
    source: RingSource,
    by_key: bool,
}

impl gpui_kit::Element for RingedField {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // A focused readonly textarea hides its caret, as a locked input's lock hint does.
        if let RingSource::Textarea(state) = &self.source {
            let s = state.read(cx);
            let locked = s.presentation().is_readonly() && s.focus_handle(cx).is_focused(window);
            if locked {
                let style = hidden_caret_style(state.entity_id(), cx);
                state.update(cx, |s, _| s.set_editor_style(style));
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The context and listeners go on this element's own dispatch node, the editor's
        // parent, so they must be set before the child's paint moves to its node.
        if let RingSource::Editor(_) = self.source {
            let mut context = gpui_kit::KeyContext::default();
            context.add(CODE_EDITOR_CONTEXT);
            window.set_key_context(context);
            window.on_action(
                std::any::TypeId::of::<FocusNextControl>(),
                |_, phase, window, cx| {
                    if phase == gpui_kit::DispatchPhase::Bubble {
                        leave_editor(true, window, cx);
                    }
                },
            );
            window.on_action(
                std::any::TypeId::of::<FocusPreviousControl>(),
                |_, phase, window, cx| {
                    if phase == gpui_kit::DispatchPhase::Bubble {
                        leave_editor(false, window, cx);
                    }
                },
            );
        }
        self.child.paint(window, cx);
        let (focus, disabled) = match &self.source {
            RingSource::Textarea(s) => {
                let s = s.read(cx);
                (s.focus_handle(cx), s.presentation().is_disabled())
            }
            RingSource::Editor(s) => {
                let s = s.read(cx);
                (s.focus_handle(cx), s.presentation().is_disabled())
            }
        };
        // Without `by_key` the field leaves the keyboard ring to the kit, as a textarea does,
        // so it paints only by pointer; with it, the field paints in both modalities.
        let kit_rings = !self.by_key && crate::focus_mode::is_keyboard(cx);
        if !kit_rings && !disabled && focus.is_focused(window) {
            paint_accent_ring(bounds, window, cx);
        }
    }
}

/// A text field keeps showing focus after a click, as on the web. The kit draws the focus
/// edge in `ring`, which a pointer press swaps for the plain border so buttons stay quiet, so
/// a focused input paints the accent ring itself while the pointer last moved focus.
fn paint_pointer_focus(
    bounds: Bounds<Pixels>,
    focus: &FocusHandle,
    disabled: bool,
    window: &mut Window,
    cx: &App,
) {
    if crate::focus_mode::is_keyboard(cx) || disabled || !focus.is_focused(window) {
        return;
    }
    paint_accent_ring(bounds, window, cx);
}

/// The accent ring's width at `rem`: 2 px at 100%, growing with zoom, never thinner.
pub fn accent_ring_width(rem: Pixels) -> Pixels {
    crate::style::snap(crate::style::ui(2.).to_pixels(rem)).max(px(2.))
}

/// The accent ring, at `bounds` with the theme's corner radius, painted inside them.
fn paint_accent_ring(bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
    let theme = cx.theme();
    let mut edge = outline(
        bounds,
        crate::focus_mode::accent_ring(theme),
        BorderStyle::Solid,
    )
    .corner_radii(Corners::all(theme.radius));
    edge.border_widths = gpui_kit::Edges::all(accent_ring_width(window.rem_size()));
    window.paint_quad(edge);
}

/// The share of the `input` edge colour an editable field lays over the surface behind it.
pub const FIELD_FILL_ALPHA: f32 = 0.1;

/// The fill every text input takes. An editable field tints whatever surface it sits on with
/// its own edge colour, so every theme draws the same subtle fill inside the same edge; a
/// disabled field drops the tint and shows only its edge, so it reads as locked.
pub fn field_fill(disabled: bool, cx: &App) -> Hsla {
    if disabled {
        cx.theme().transparent
    } else {
        cx.theme().input.opacity(FIELD_FILL_ALPHA)
    }
}

/// The sides of a box that take [`RingRoom`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RingSides {
    /// The top side.
    pub top: bool,
    /// The right side.
    pub right: bool,
    /// The bottom side.
    pub bottom: bool,
    /// The left side.
    pub left: bool,
}

impl RingSides {
    /// Every side.
    pub const ALL: Self = Self::new(true, true, true, true);
    /// The top side only.
    pub const TOP: Self = Self::new(true, false, false, false);
    /// The right side only.
    pub const RIGHT: Self = Self::new(false, true, false, false);
    /// The bottom side only.
    pub const BOTTOM: Self = Self::new(false, false, true, false);
    /// The left side only.
    pub const LEFT: Self = Self::new(false, false, false, true);

    const fn new(top: bool, right: bool, bottom: bool, left: bool) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }
}

impl std::ops::BitOr for RingSides {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        Self::new(
            self.top || o.top,
            self.right || o.right,
            self.bottom || o.bottom,
            self.left || o.left,
        )
    }
}

/// Room for the kit's keyboard ring, which paints `FOCUS_RING_ROOM` outside a control and is
/// cut wherever a clipping ancestor sits flush with that control.
pub trait RingRoom: gpui_kit::Styled + Sized {
    /// Pads the `sides` by the ring's room, so a child flush with them keeps its ring inside
    /// this box's clip. It replaces any padding already set on those sides, so a box that
    /// needs more sets the sum itself.
    fn ring_room(mut self, sides: RingSides) -> Self {
        let pad = self.style();
        let room = Some(gpui_kit::DefiniteLength::from(FOCUS_RING_ROOM));
        if sides.top {
            pad.padding.top = room;
        }
        if sides.right {
            pad.padding.right = room;
        }
        if sides.bottom {
            pad.padding.bottom = room;
        }
        if sides.left {
            pad.padding.left = room;
        }
        self
    }

    /// Grows this box out by the ring's room on `sides` and pads it back in, so its children
    /// keep their place while its clip moves out. The parent must have that room inside its
    /// own clip, and the box must stretch rather than set its size on those axes.
    fn ring_outset(mut self, sides: RingSides) -> Self {
        let out = Some(gpui_kit::Length::from(-FOCUS_RING_ROOM));
        let margin = &mut self.style().margin;
        if sides.top {
            margin.top = out;
        }
        if sides.right {
            margin.right = out;
        }
        if sides.bottom {
            margin.bottom = out;
        }
        if sides.left {
            margin.left = out;
        }
        self.ring_room(sides)
    }
}

impl<T: gpui_kit::Styled> RingRoom for T {}

/// The fill the kit gives a hovered ghost button, for a control that should hover as the
/// title bar's buttons do.
pub fn ghost_hover_fill(cx: &App) -> Hsla {
    let accent = cx.theme().accent;
    if cx.theme().mode.is_dark() {
        accent.opacity(0.5)
    } else {
        accent
    }
}

/// A ring in the theme's ring colour over its `relative` parent, for a borderless kit
/// control that draws no focus ring of its own; tests find it by `id`.
pub fn ring_overlay(id: &'static str, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(cx.theme().ring)
}

/// A monospace method label occupying the fixed method column, coloured by its method.
#[derive(IntoElement)]
pub struct MethodTag {
    label: SharedString,
    class: StatusClass,
    record: Option<(TagPaints, SharedString)>,
}

/// The text colour each recorded method tag applied in its latest render, by record id.
pub type TagPaints = Rc<RefCell<HashMap<SharedString, Hsla>>>;

impl MethodTag {
    /// The abbreviated method this tag shows.
    pub fn label(&self) -> &SharedString {
        &self.label
    }

    /// Replaces the shown label, keeping the colour of the tag's method.
    pub fn with_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// The colour class of the tag's method.
    pub fn class(&self) -> StatusClass {
        self.class
    }

    /// The text colour: the class's theme colour, on a selected row as anywhere else.
    pub fn color(&self, cx: &App) -> Hsla {
        self.class.color(cx)
    }

    /// Writes the colour this tag applies into `paints` under `id`, from its own render.
    pub fn record(mut self, paints: &TagPaints, id: SharedString) -> Self {
        self.record = Some((Rc::clone(paints), id));
        self
    }
}

/// The tag a request row shows: the kind of one the app cannot send yet, else its method.
pub fn request_tag(
    method: Option<&str>,
    unsupported: Option<crate::snapshot::Unsupported>,
) -> Option<MethodTag> {
    if let Some(kind) = unsupported {
        return Some(method_tag("").with_label(kind.tag()));
    }
    method.map(method_tag)
}

/// A method tag for `method`, abbreviated by [`short_method`].
pub fn method_tag(method: &str) -> MethodTag {
    MethodTag {
        label: short_method(method),
        class: method_class(method),
        record: None,
    }
}

impl RenderOnce for MethodTag {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color(cx);
        if let Some((paints, id)) = self.record {
            paints.borrow_mut().insert(id, color);
        }
        div()
            .w(METHOD_COLUMN)
            .flex_none()
            .overflow_hidden()
            .whitespace_nowrap()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(TEXT_SMALL)
            .text_color(color)
            .child(self.label)
    }
}

/// The colour class of an HTTP status code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusClass {
    /// 2xx.
    Success,
    /// 3xx.
    Info,
    /// 4xx.
    Warning,
    /// 5xx.
    Danger,
    /// Anything outside 200 to 599.
    Muted,
}

/// Classifies `status` by its hundreds digit; informational and out-of-range codes are muted.
pub fn status_class(status: u16) -> StatusClass {
    match status {
        200..=299 => StatusClass::Success,
        300..=399 => StatusClass::Info,
        400..=499 => StatusClass::Warning,
        500..=599 => StatusClass::Danger,
        _ => StatusClass::Muted,
    }
}

/// Classifies an HTTP `method`, ignoring case. The theme has no purple, so PUT and PATCH
/// share the info colour; uncommon methods stay muted.
pub fn method_class(method: &str) -> StatusClass {
    match method.to_ascii_uppercase().as_str() {
        "GET" => StatusClass::Success,
        "POST" => StatusClass::Warning,
        "PUT" | "PATCH" => StatusClass::Info,
        "DELETE" => StatusClass::Danger,
        _ => StatusClass::Muted,
    }
}

impl StatusClass {
    /// The class's text colour in the current theme.
    pub fn color(self, cx: &App) -> Hsla {
        let t = cx.theme();
        match self {
            StatusClass::Success => t.success,
            StatusClass::Info => t.info,
            StatusClass::Warning => t.warning,
            StatusClass::Danger => t.danger,
            StatusClass::Muted => t.muted_foreground,
        }
    }
}

/// A status code and reason drawn in the status colour on its tinted fill.
#[derive(IntoElement)]
pub struct StatusPill {
    class: StatusClass,
    text: SharedString,
}

impl StatusPill {
    /// The colour class the pill renders with.
    pub fn class(&self) -> StatusClass {
        self.class
    }

    /// The pill's text: "200 OK", or just the code when the reason is empty.
    pub fn text(&self) -> SharedString {
        self.text.clone()
    }
}

/// A status pill for `status` and its `reason` phrase.
pub fn status_pill(status: u16, reason: &str) -> StatusPill {
    let text = if reason.is_empty() {
        status.to_string()
    } else {
        format!("{status} {reason}")
    };
    // The reason phrase is the server's own words.
    StatusPill {
        class: status_class(status),
        text: display_safe(text).into(),
    }
}

impl RenderOnce for StatusPill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.class.color(cx);
        let bg = match self.class {
            StatusClass::Success => theme::status_fill(Status::Success, cx),
            StatusClass::Info => theme::status_fill(Status::Info, cx),
            StatusClass::Warning => theme::status_fill(Status::Warning, cx),
            StatusClass::Danger => theme::status_fill(Status::Danger, cx),
            StatusClass::Muted => cx.theme().muted,
        };
        let t = cx.theme();
        div()
            .flex_none()
            .px(SPACE_2)
            .rounded(t.radius)
            .bg(bg)
            .text_color(color)
            .text_size(TEXT_SMALL)
            .child(self.text)
    }
}

/// The unsaved-changes dot: a filled circle in the theme foreground.
pub fn dirty_dot(id: impl Into<ElementId>) -> Stateful<Div> {
    // The builder has no `App`, so the theme is read when the canvas paints.
    div()
        .id(id)
        .size(DOT)
        .flex_none()
        .aria_label("Unsaved changes")
        .child(
            canvas(
                |_, _, _| {},
                |bounds, _, window, cx| {
                    let color = cx.theme().foreground;
                    window.paint_quad(
                        fill(bounds, color).corner_radii(Corners::all(resolve(DOT, window) / 2.)),
                    );
                },
            )
            .size_full(),
        )
}

/// The roll-up mark of a collapsed folder: a muted dot, quieter than [`dirty_dot`], naming in
/// words that something inside changed.
pub fn rollup_dot(id: ElementId) -> impl IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .size(DOT)
        .flex_none()
        .aria_label("Changes inside")
        .child(
            canvas(
                |_, _, _| {},
                |bounds, _, window, cx| {
                    let color = cx.theme().muted_foreground;
                    window.paint_quad(
                        fill(bounds, color).corner_radii(Corners::all(resolve(DOT, window) / 2.)),
                    );
                },
            )
            .size_full(),
        )
        .tooltip(self::tooltip(|window, cx| {
            Tooltip::new("Changes inside").build(window, cx)
        }))
}

/// Opens a dialog through the kit. Every app dialog opens here, so a tooltip can tell a
/// dialog opened after it was shown.
// The one caller of the kit's opener that clippy lets through, since this one counts.
#[allow(clippy::disallowed_methods)]
pub fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) {
    count_dialog_open(window, cx);
    let host = HostFocus::default();
    let first = host.clone();
    gpui_kit::component::WindowExt::open_dialog(window, cx, move |dialog, window, cx| {
        let dialog = build(dialog, window, cx);
        first.after_build(window, cx);
        dialog
    });
    host.record(window, cx);
}

/// Opens an alert dialog through the kit, counted as [`open_dialog`] counts a dialog.
// The kit's alert opener, let through here for the same reason.
#[allow(clippy::disallowed_methods)]
fn open_alert_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static,
) {
    count_dialog_open(window, cx);
    let host = HostFocus::default();
    let first = host.clone();
    gpui_kit::component::WindowExt::open_alert_dialog(window, cx, move |dialog, window, cx| {
        let dialog = build(dialog, window, cx);
        first.after_build(window, cx);
        dialog
    });
    host.record(window, cx);
}

/// Opens an alert titled `title` over `description`, which may quote a path or an error, so
/// the hidden characters of both are marked.
pub fn alert(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    alert_then(title, description, |_, _| {}, window, cx);
}

/// [`alert`], calling `on_close` when the alert closes by any route.
pub fn alert_then(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, description) = (display_safe_shared(title), display_safe_shared(description));
    let on_close = Rc::new(on_close);
    open_alert_dialog(window, cx, move |dialog, _, _| {
        let on_close = Rc::clone(&on_close);
        dialog
            .title(title.clone())
            .description(description.clone())
            .on_close(move |_, window, cx| on_close(window, cx))
    });
}

/// The focus host of a dialog being opened. After the first frame the kit moves focus from
/// the host to the first control; app dialogs keep it on the host, where Enter answers the
/// default and Tab walks the buttons from the first.
#[derive(Clone, Default)]
struct HostFocus(Rc<RefCell<Option<FocusHandle>>>);

impl HostFocus {
    /// Takes the host the kit's opener has just focused.
    fn record(&self, window: &Window, cx: &App) {
        *self.0.borrow_mut() = window.focused(cx);
    }

    /// Runs after each build; on the first, with the host still focused, takes focus back
    /// once the kit has moved it. The kit defers its move from this frame, so a defer
    /// queued from a defer runs after it.
    fn after_build(&self, window: &mut Window, cx: &mut App) {
        let Some(host) = self.0.borrow_mut().take() else {
            return;
        };
        if !host.is_focused(window) {
            return;
        }
        window.defer(cx, move |window, cx| {
            window.defer(cx, move |window, cx| {
                if !host.is_focused(window) && host.contains_focused(window, cx) {
                    host.focus(window, cx);
                }
            });
        });
    }
}

/// How many dialogs the app has opened in `window` so far.
pub fn dialog_opens(window: &Window, cx: &App) -> u64 {
    cx.try_global::<DialogOpens>()
        .and_then(|opens| opens.0.get(&window.window_handle().window_id()))
        .copied()
        .unwrap_or(0)
}

// The kit keeps no count of the dialogs it has opened, so the app keeps one per window.
#[derive(Default)]
struct DialogOpens(HashMap<gpui_kit::WindowId, u64>);

impl gpui_kit::Global for DialogOpens {}

fn count_dialog_open(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    *cx.default_global::<DialogOpens>().0.entry(id).or_default() += 1;
}

/// The tooltip `build` makes, hidden while a dialog opened after it was shown lies over the
/// window. It takes the place of the popup the keyboard brought up, see [`hush_tip`]. Every
/// element tooltip goes through this; a kit button's tooltip needs none.
pub fn tooltip(
    build: impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    move |window, cx| {
        // This tooltip replaces the popup the keyboard brought up.
        hush_tip(window, cx);
        let tip = build(window, cx);
        let opens_at_show = dialog_opens(window, cx);
        cx.new(|_| CoverableTip { tip, opens_at_show }).into()
    }
}

// GPUI keeps an element's tooltip while the pointer stays inside the element's bounds, even
// once a modal covers it. A tip can only start on the top layer, so any dialog opened after it
// was shown covers its control, whether that control sits in the window or in a dialog.
struct CoverableTip {
    tip: gpui_kit::AnyView,
    opens_at_show: u64,
}

impl Render for CoverableTip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::WindowExt as _;
        let covered =
            window.has_active_dialog(cx) && dialog_opens(window, cx) != self.opens_at_show;
        div().when(!covered, |d| d.child(self.tip.clone()))
    }
}

/// A tooltip of `text` whose element tests find by `id`, named by the text itself.
pub fn text_tooltip(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let (id, text): (SharedString, SharedString) = (id.into(), display_safe_shared(text));
    self::tooltip(move |window, cx| {
        let (id, text) = (id.clone(), text.clone());
        Tooltip::element(move |_, _| {
            div()
                .id(id.clone())
                .test_support()
                .aria_label(text.clone())
                .child(text.clone())
        })
        .build(window, cx)
    })
}

/// As [`text_tooltip`], for a long text such as a whole error: it wraps at a fixed width
/// instead of running on one line past the window's edge.
pub fn wrapped_text_tooltip(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let (id, text): (SharedString, SharedString) = (id.into(), display_safe_shared(text));
    self::tooltip(move |window, cx| {
        let (id, text) = (id.clone(), text.clone());
        Tooltip::element(move |_, _| {
            div()
                .id(id.clone())
                .test_support()
                .aria_label(text.clone())
                .whitespace_normal()
                .child(text.clone())
        })
        .max_w(crate::style::WRAPPED_TOOLTIP_WIDTH)
        .build(window, cx)
    })
}

/// As [`text_tooltip`], but placed on `placement`'s side of the bounds `anchor` was last painted
/// at instead of under the pointer, through the kit's tooltip positioner.
pub fn text_tooltip_beside(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    anchor: Rc<Cell<Bounds<Pixels>>>,
    placement: Placement,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let tip = text_tooltip(id, text);
    move |window, cx| {
        let tip = tip(window, cx);
        let anchor = Rc::clone(&anchor);
        cx.new(|_| TooltipBeside {
            anchor,
            placement,
            tip,
        })
        .into()
    }
}

struct TooltipBeside {
    anchor: Rc<Cell<Bounds<Pixels>>>,
    placement: Placement,
    tip: gpui_kit::AnyView,
}

impl Render for TooltipBeside {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        TooltipPositioner::new(self.anchor.get())
            .placement(self.placement)
            .child(self.tip.clone())
    }
}

/// A file's git letter, named in words by its label and tooltip so colour never carries it
/// alone: success for added and untracked, danger for conflicted, muted otherwise.
pub fn git_letter(id: ElementId, change: &GitChange, cx: &App) -> impl IntoElement + use<> {
    let color = match change {
        GitChange::Added | GitChange::Untracked => cx.theme().success,
        GitChange::Conflicted => cx.theme().danger,
        _ => cx.theme().muted_foreground,
    };
    let words = change.description();
    div()
        .id(id)
        .test_support()
        .flex_none()
        .aria_label(words)
        .text_color(color)
        .child(change.letter())
        .tooltip(self::tooltip(move |window, cx| {
            Tooltip::new(words).build(window, cx)
        }))
}

/// The "has content" mark of a tab: a muted dot the size of [`dirty_dot`], whose muted colour
/// keeps it apart from unsaved changes. `words` names it; the tab shows them on hover.
pub fn content_dot(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    // Painted like `dirty_dot`, since the builder has no `App` to read the theme from.
    let words = words.into();
    div().id(id).size(DOT).flex_none().aria_label(words).child(
        canvas(
            |_, _, _| {},
            |bounds, _, window, cx| {
                let color = cx.theme().muted_foreground;
                window.paint_quad(
                    fill(bounds, color).corner_radii(Corners::all(resolve(DOT, window) / 2.)),
                );
            },
        )
        .size_full(),
    )
}

/// The element ids of a section tab's parts, each paired with the tab's index.
#[allow(missing_docs)]
pub struct SectionTabIds {
    pub tab: &'static str,
    pub label: &'static str,
    pub count: &'static str,
    pub mark: &'static str,
    pub tooltip: &'static str,
}

/// The content of a section tab: its label, then a count badge for a nonzero `count`, else a
/// [`content_dot`] when `mark` names what the section holds; `trailing` follows them.
pub fn section_tab(
    ids: &SectionTabIds,
    ix: usize,
    label: impl Into<SharedString>,
    count: Option<usize>,
    mark: Option<SharedString>,
    trailing: Option<AnyElement>,
) -> impl IntoElement {
    let badge = count.and_then(count_badge);
    let mark = if badge.is_some() { None } else { mark };
    let marker = match badge {
        Some(badge) => Some(
            div()
                .id((ids.count, ix))
                .test_support()
                .child(badge)
                .into_any_element(),
        ),
        None => mark.clone().map(|words| {
            content_dot((ids.mark, ix), words)
                .test_support()
                .into_any_element()
        }),
    };
    // The dot is too small to aim at, so the whole tab says what it marks.
    h_flex()
        .id((ids.tab, ix))
        .test_support()
        .relative()
        .when_some(mark, |d, words| d.tooltip(text_tooltip(ids.tooltip, words)))
        .text_size(TEXT_CONTROL)
        .line_height(relative(TAB_LINE_HEIGHT))
        .px(SPACE_0)
        .gap(SPACE_1)
        .items_center()
        .child(div().id((ids.label, ix)).test_support().child(label.into()))
        .children(marker)
        .children(trailing)
}

/// The key context an [`icon_button`]'s tooltip finds its action's shortcut in. Each such
/// action is a Shell command, and naming the context keeps the hint when focus is elsewhere.
pub const ICON_TIP_CONTEXT: Option<&str> = Some(SHELL_CONTEXT);

thread_local! {
    /// The key context the latest action-carrying [`icon_button`] gave its tooltip.
    static LAST_TIP_CONTEXT: Cell<Option<Option<&'static str>>> = const { Cell::new(None) };
}

/// The key context the latest [`icon_button`] with an action gave its tooltip, on this
/// thread: `None` before any such button, `Some(None)` for a tooltip with no context. Tests
/// use it because the harness cannot see tooltips.
pub fn last_icon_tip_context() -> Option<Option<&'static str>> {
    LAST_TIP_CONTEXT.with(Cell::get)
}

thread_local! {
    /// The icon each response header and body bar icon control was last built with, by
    /// element id.
    static GLYPHS: RefCell<HashMap<&'static str, IconName>> = RefCell::new(HashMap::new());
}

/// Records that the response header or body bar control `id` shows `icon`, and hands the
/// icon back for the control's builder. Always on, since tests cannot see an svg's path.
/// It stores the icon, not its path, so an unchanged render builds and allocates nothing.
/// A new header or body bar icon control goes through here and into the id lists of
/// `no_two_shown_icon_controls_share_a_glyph`.
pub fn glyph(id: &'static str, icon: IconName) -> IconName {
    GLYPHS.with(|g| {
        let mut g = g.borrow_mut();
        if g.get(id) != Some(&icon) {
            g.insert(id, icon);
        }
    });
    icon
}

/// Every `(id, glyph path)` [`glyph`] recorded on this thread since the last clear.
pub fn recorded_glyphs() -> Vec<(&'static str, SharedString)> {
    GLYPHS.with(|g| g.borrow().iter().map(|(k, v)| (*k, v.path())).collect())
}

/// Forgets every glyph [`glyph`] recorded on this thread.
pub fn clear_recorded_glyphs() {
    GLYPHS.with(|g| g.borrow_mut().clear());
}

/// A compact ghost button showing `icon`. With an action, its tooltip shows the action's
/// key binding and a click dispatches the action from the focused element.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: &str,
    action: Option<&dyn Action>,
    cx: &App,
) -> IconButton {
    tipped(icon_base(id, icon, tooltip, cx), tooltip, action)
}

/// An [`icon_button`] without its icon: the caller adds everything it shows as a child and sets
/// its size.
pub fn face_button(
    id: impl Into<ElementId>,
    tooltip: &str,
    action: Option<&dyn Action>,
    cx: &App,
) -> IconButton {
    debug_assert!(!tooltip.trim().is_empty(), "the button needs a name");
    let button = IconButton::new(id)
        .solid_ring(cx)
        .ghost()
        .compact()
        .accessibility_label(tooltip.to_string());
    tipped(button, tooltip, action)
}

// `button` with `tooltip`; with an action, the tooltip shows its key and a click runs it.
fn tipped(button: IconButton, tooltip: &str, action: Option<&dyn Action>) -> IconButton {
    match action {
        Some(action) => {
            let owned = action.boxed_clone();
            let context = ICON_TIP_CONTEXT;
            LAST_TIP_CONTEXT.with(|c| c.set(Some(context)));
            button
                .tooltip_with_action(tooltip.to_string(), action, context)
                .on_click(move |_, window, cx| window.dispatch_action(owned.boxed_clone(), cx))
        }
        None => button.tooltip(tooltip.to_string()),
    }
}

// An icon button with no tooltip yet, named by its tooltip's words.
fn icon_base(id: impl Into<ElementId>, icon: IconName, tooltip: &str, cx: &App) -> IconButton {
    // The kit names a button from its label or `accessibility_label`, never its tooltip, so
    // an icon-only button would be nameless without this.
    debug_assert!(!tooltip.trim().is_empty(), "an icon button needs a tooltip");
    // Square by its height, so an out-of-flow child, which sizes it as a labelled button, and
    // the ring's reserved border leave it as wide as it is tall.
    IconButton::new(id)
        .solid_ring(cx)
        .ghost()
        .compact()
        .aspect_ratio(1.)
        .icon(icon)
        .accessibility_label(tooltip.to_string())
}

/// An [`icon_button`] that flips between two faces under one element `id`, so its focus
/// handle, and with it keyboard focus, survives the flip. `face` names the current face on an
/// out-of-flow marker child that covers the button, for tests to find and click.
pub fn swap_icon_button(
    id: impl Into<ElementId>,
    face: impl Into<ElementId>,
    icon: IconName,
    tooltip: &str,
    cx: &App,
) -> IconButton {
    // An icon-only button sizes itself square only without children; the compact padding
    // around the one icon comes to the same square.
    icon_button(id, icon, tooltip, None, cx).child(
        div()
            .id(face)
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
    )
}

/// The element id of a [`KeyTip`] tooltip's words, which tests find it by; its label is the
/// words and key as [`KeyTip::described`] spells them.
pub const KEY_TIP_ID: &str = "key-tip";

/// A tooltip's words and the key bound to its action, which the tooltip shows beside the words
/// in the kit's key style, as an action tooltip does.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyTip {
    /// The words.
    pub label: SharedString,
    /// The key bound to the action, if any.
    pub key: Option<Keystroke>,
}

impl KeyTip {
    /// `label` and the newest key bound to `action` in any context. The kit's own lookup parses
    /// a context string, which cannot name a nested one such as the sidebar tree's.
    pub fn new(label: impl Into<SharedString>, action: &dyn Action, cx: &App) -> Self {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let key = keymap
            .bindings_for_action(action)
            .next_back()
            .and_then(|b| b.keystrokes().first().map(|k| k.as_keystroke().clone()));
        Self {
            label: label.into(),
            key,
        }
    }

    /// `label` with no key.
    pub fn plain(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            key: None,
        }
    }

    /// The words followed by the key, as in "Run (Shift+Enter)": what a screen reader hears.
    pub fn described(&self) -> SharedString {
        match &self.key {
            Some(key) => format!("{} ({})", self.label, Kbd::format(key)).into(),
            None => self.label.clone(),
        }
    }

    /// Builds the tooltip: the words, and the key after them as the kit draws an action's key.
    pub fn build(&self) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
        let (label, key, described) = (self.label.clone(), self.key.clone(), self.described());
        self::tooltip(move |window, cx| {
            let (label, described) = (label.clone(), described.clone());
            Tooltip::element(move |_, _| {
                div()
                    .id(KEY_TIP_ID)
                    .test_support()
                    .aria_label(described.clone())
                    .child(label.clone())
            })
            .key_binding(key.clone().map(Kbd::new))
            .build(window, cx)
        })
    }
}

/// A kit button whose tooltip shows a [`KeyTip`], in place of the kit's text tooltip.
pub trait KeyTooltip: Sized {
    /// Gives the button `tip` as its tooltip.
    fn key_tooltip(self, tip: KeyTip) -> Self;
}

impl KeyTooltip for Button {
    fn key_tooltip(mut self, tip: KeyTip) -> Self {
        // The kit's button takes only text for its own tooltip, so the tip goes on the
        // element beneath it.
        self.interactivity().tooltip(tip.build());
        self
    }
}

/// An [`icon_button`] whose tooltip is `tip`, for an action bound in a context the kit's
/// tooltip lookup cannot name. It dispatches nothing; the caller handles the click.
pub fn key_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tip: KeyTip,
    cx: &App,
) -> IconButton {
    icon_base(id, icon, &tip.label, cx).key_tooltip(tip)
}

/// A kit button whose keyboard focus draws the app's solid ring, the colour and weight of a
/// tab's, in place of the kit's half-transparent band. A mouse press draws none.
pub trait SolidRing: Sized {
    /// Swaps the kit's focus band for the solid ring; every app button takes it.
    fn solid_ring(self, cx: &App) -> Self;
}

impl SolidRing for Button {
    fn solid_ring(self, cx: &App) -> Self {
        use gpui_kit::component::FocusableExt as _;
        let ring = cx.theme().ring;
        // The border is reserved in every state, so focus never moves the content. It keeps
        // the variant's own edge colour, which a borderless variant draws transparent.
        let button = self.focus_ring(false).border_1();
        if !crate::focus_mode::is_keyboard(cx) {
            return button;
        }
        // A 1px gap inside the ring, so a fill as bright as the ring still shows one; an
        // inset shadow two wide, under the ring's border, leaves the layout as it is.
        let gap = BoxShadow::new(px(0.), px(0.), focus_gap(cx.theme()))
            .spread_radius(px(2.))
            .inset();
        button.focus(move |s| s.border_color(ring).shadow(vec![gap]))
    }
}

/// The colour between a focused button's ring and its fill: the page, which the ring already
/// reaches 3:1 against.
pub fn focus_gap(theme: &gpui_kit::component::Theme) -> Hsla {
    theme.background
}

/// Marks `control` as a title-bar control: a press that lands on it never arms the bar's
/// window move, whether or not the control marks the press handled.
pub fn no_window_move<E: gpui_kit::InteractiveElement>(control: E) -> E {
    control.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// How bad the news in a failure toast is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// Part of the work was done.
    Warning,
    /// None of the work was done.
    Error,
}

// What draws under a toast's text: an empty marker a test finds, or a layer that watches the
// pointer. A button belongs in a `NoticeAction`, or the log would miss it.
type NoticeExtra = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

// Buttons under a toast's text: the room above them, whether they are small, and what they run.
struct NoticeRow {
    top: Rems,
    small: bool,
    actions: Vec<SharedAction>,
}

/// A toast one of the helpers below built. The app draws its text itself, as a live region a
/// screen reader speaks, since the kit draws a message as plain text no reader can reach.
pub struct Notice {
    note: Notification,
    text: SharedString,
    kind: Option<ToastKind>,
    extra: Option<NoticeExtra>,
    row: Option<NoticeRow>,
    // Every action the toast offers, the main one first, as the log keeps them.
    actions: Vec<SharedAction>,
}

impl Notice {
    fn new(note: Notification, message: impl Into<SharedString>, kind: Option<ToastKind>) -> Self {
        let text = display_safe_shared(message);
        Self {
            note,
            text,
            kind,
            extra: None,
            row: None,
            actions: Vec::new(),
        }
    }

    /// Pushing another toast of type `T` replaces this one.
    pub fn id<T: Sized + 'static>(mut self) -> Self {
        self.note = self.note.id::<T>();
        self
    }

    /// As [`Notice::id`], for one toast of type `T` per `key`.
    pub fn id1<T: Sized + 'static>(mut self, key: impl Into<ElementId>) -> Self {
        self.note = self.note.id1::<T>(key);
        self
    }

    /// The toast's action button; a toast with one stays up until it is closed.
    pub fn action(self, action: NoticeAction) -> Self {
        self.action_button(action, None)
    }

    /// As [`Notice::action`], with `over` drawn over the button, such as a layer that watches
    /// the pointer.
    pub fn action_under(
        self,
        action: NoticeAction,
        over: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.action_button(action, Some(Rc::new(over)))
    }

    fn action_button(mut self, action: NoticeAction, over: Option<NoticeExtra>) -> Self {
        let action = SharedAction::new(action);
        self.actions.push(action.clone());
        self.note = self.note.action(move |_, window, cx| {
            let over = over.as_ref().map(|draw| draw(window, cx));
            notice_button(&action, cx).children(over)
        });
        self
    }

    /// Draws a row of buttons for `actions` under the toast's text, `top` below it.
    pub fn actions_below(
        mut self,
        top: Rems,
        small: bool,
        actions: impl IntoIterator<Item = NoticeAction>,
    ) -> Self {
        let actions: Vec<_> = actions.into_iter().map(SharedAction::new).collect();
        self.actions.extend(actions.iter().cloned());
        self.row = Some(NoticeRow {
            top,
            small,
            actions,
        });
        self
    }

    /// Whether the toast closes by itself after the kit's timeout.
    pub fn autohide(mut self, autohide: bool) -> Self {
        self.note = self.note.autohide(autohide);
        self
    }

    /// Closes the toast by itself after `timeout` instead of the kit's five seconds.
    pub fn timeout(mut self, timeout: std::time::Duration) -> Self {
        self.note = self.note.timeout(Some(timeout));
        self
    }

    /// Draws `content` under the toast's text; a second call replaces the first.
    pub fn content(
        mut self,
        content: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.extra = Some(Rc::new(content));
        self
    }
}

// The button of `action` in the toast `cx` draws. It stays drawn when the action is spent: only
// a click asks whether it still applies.
fn notice_button(action: &SharedAction, cx: &mut Context<Notification>) -> Button {
    let run = action.clone();
    Button::new(action.id())
        .solid_ring(cx)
        .ghost()
        .label(action.label())
        .when_some(action.key_tip(cx), |b, tip| b.key_tooltip(tip))
        .on_click(move |_, window, cx| run.perform(window, cx))
}

/// A toast's text as it is drawn and announced: `text` is already marked. An error interrupts
/// what the reader is saying; anything else waits its turn.
pub fn notice_text(text: impl Into<SharedString>, kind: Option<ToastKind>) -> LiveRegion {
    let region = LiveRegion::new("toast-text", text)
        .text_sm()
        .line_height(gpui_kit::rems(1.25));
    match kind {
        Some(ToastKind::Error) => region.assertive(),
        Some(ToastKind::Warning) | None => region,
    }
}

/// A neutral toast: a message with no type, so the kit draws no icon. A toast may quote a name
/// or an error, so its hidden characters are marked, here and in every toast helper below;
/// nothing else in the app constructs the kit's notification.
pub fn info_toast(message: impl Into<SharedString>) -> Notice {
    Notice::new(Notification::new(), message, None)
}

/// Shows a toast built by one of the helpers here. The kit's own push also takes bare text and
/// turns it into a toast unmarked, so the app pushes through this, which takes only a built one.
pub trait PushToast {
    /// Shows `toast` in this window.
    fn push_toast(&mut self, toast: Notice, cx: &mut App);
}

impl PushToast for Window {
    fn push_toast(&mut self, toast: Notice, cx: &mut App) {
        use gpui_kit::component::WindowExt as _;
        let Notice {
            note,
            text,
            kind,
            extra,
            row,
            actions,
        } = toast;
        crate::notice_log::record(text.clone(), kind, &actions, cx);
        let before = self.notifications(cx);
        // The text sits where the kit would draw a message, with the extra right under it.
        let note = note.content(move |_, window, cx| {
            let extra = extra.as_ref().map(|draw| draw(window, cx));
            let row = row.as_ref().map(|row| {
                let buttons = (row.actions.iter())
                    .map(|a| notice_button(a, cx).when(row.small, |b| b.small()))
                    .collect::<Vec<_>>();
                h_flex().mt(row.top).gap(SPACE_2).children(buttons)
            });
            v_flex()
                .child(notice_text(text.clone(), kind))
                .children(extra)
                .children(row)
                .into_any_element()
        });
        self.push_notification(note, cx);
        // Told now, since the log may run an action before its toast is first drawn.
        let now = self.notifications(cx);
        if let Some(toast) = now.iter().find(|n| !before.contains(n)) {
            let toast = toast.downgrade();
            let dismiss: crate::notice_log::Dismiss = Rc::new(move |window, cx| {
                toast.update(cx, |n, cx| n.dismiss(window, cx)).ok();
            });
            for action in &actions {
                action.shown_by(Rc::clone(&dismiss));
            }
        }
    }
}

/// A warning toast saying `message`: part of the work was done, or something needs a look.
pub fn warning_toast(message: impl Into<SharedString>) -> Notice {
    let note = Notification::new().with_type(NotificationType::Warning);
    Notice::new(note, message, Some(ToastKind::Warning))
}

/// An error toast saying `message`: none of the work was done.
pub fn error_toast(message: impl Into<SharedString>) -> Notice {
    let note = Notification::new().with_type(NotificationType::Error);
    Notice::new(note, message, Some(ToastKind::Error))
}

/// A failure toast of `kind` saying `message`. It holds an empty marker, `toast-warning` or
/// `toast-error`, since the kit offers no way to read a drawn toast's kind.
pub fn kind_toast(kind: ToastKind, message: impl Into<SharedString>) -> Notice {
    let toast = match kind {
        ToastKind::Warning => warning_toast(message),
        ToastKind::Error => error_toast(message),
    };
    let marker = toast_marker(kind);
    toast.content(move |_, _| div().id(marker).test_support().into_any_element())
}

/// The id of the empty marker in a failure toast of `kind`.
pub(crate) fn toast_marker(kind: ToastKind) -> &'static str {
    match kind {
        ToastKind::Warning => "toast-warning",
        ToastKind::Error => "toast-error",
    }
}

/// `menu` with its check marks at the right end of their rows, where the kit's selects draw
/// theirs, so every list that marks a choice marks it on the same side.
pub fn checks_right(menu: PopupMenu) -> PopupMenu {
    menu.check_side(gpui_kit::base::Side::Right)
}

/// A compact ghost chevron (id `id`) whose dropdown lists `labels` in order with `selected`
/// checked; choosing one calls `on_pick` with its index. For a strip whose tabs overflow.
pub fn strip_overflow(
    id: impl Into<ElementId>,
    labels: Vec<SharedString>,
    selected: usize,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let on_pick = Rc::new(on_pick);
    let chevron = IconButton::new(id)
        .solid_ring(cx)
        .ghost()
        .compact()
        .icon(IconName::ChevronDown)
        .accessibility_label("All tabs");
    strip_chevron(
        square_button(chevron, strip_button(settings::density(cx))).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |mut menu, window, _| {
                let height = window.window_bounds().get_bounds().size.height;
                menu = menu.scrollable(menu_may_overflow(labels.len(), height, window.rem_size()));
                menu = checks_right(menu);
                for (ix, label) in labels.iter().enumerate() {
                    let on_pick = Rc::clone(&on_pick);
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(ix == selected)
                            .on_click(move |_, window, cx| on_pick(ix, window, cx)),
                    );
                }
                menu
            },
        ),
    )
}

/// `button` as a square with sides of `side`. A locked button is laid out as one with a label,
/// whose own least width and padding must go too.
pub(crate) fn square_button(button: IconButton, side: Rems) -> IconButton {
    button.size(side).min_w(side).p_0()
}

/// `button` as the square a table row holds at the chosen density.
pub(crate) fn table_button(button: IconButton, cx: &App) -> IconButton {
    square_button(button, crate::style::table_button(cx))
}

/// Whether a dropdown of `rows` entries may outgrow the kit's menu height in a window
/// `window_height` tall at `rem`, so it must scroll.
pub fn menu_may_overflow(rows: usize, window_height: Pixels, rem: Pixels) -> bool {
    // The kit caps a scrolling menu at half the window or 28.125 rem; a row is reckoned a
    // little taller than the kit draws it, so a list near the cap scrolls rather than clips.
    let cap = (window_height * 0.5).min(rem * 28.125) - rem * 0.5;
    rem * 2.25 * rows as f32 > cap
}

/// A tab strip's overflow `chevron`, boxed with the ring's room on both sides: the strip ends
/// flush with a clipping edge on its right, and the tabs' viewport and its right fade, painted
/// after the chevron, end at its left. The room comes out of the viewport, not the window.
pub fn strip_chevron(chevron: impl IntoElement) -> impl IntoElement {
    div()
        .flex_none()
        .ring_room(RingSides::LEFT | RingSides::RIGHT)
        .child(chevron)
}

/// A compact outline button (id `id`) showing `current` with a chevron; its dropdown lists
/// `labels` in order with `selected` checked, and choosing one calls `on_pick` with its index.
pub fn select(
    id: impl Into<SharedString>,
    name: &str,
    current: SharedString,
    labels: Vec<SharedString>,
    selected: usize,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let on_pick = Rc::new(on_pick);
    let id: SharedString = id.into();
    // The value text carries the shown name, so tests and assistive tools can read it.
    let value_id = SharedString::from(format!("{id}-value"));
    let chevron_id = SharedString::from(format!("{id}-chevron"));
    let accessible = format!("{name}: {current}");
    Button::new(id)
        .solid_ring(cx)
        .outline()
        .compact()
        .when_some(crate::theme::select_open_fill(cx.theme()), |b, fill| {
            b.bg(fill)
        })
        .max_w(SELECT_MAX_WIDTH)
        .accessibility_label(accessible)
        .child(
            h_flex()
                .gap(SPACE_1)
                .min_w_0()
                .child(
                    div()
                        .id(value_id)
                        .min_w_0()
                        .truncate()
                        .test_support()
                        .aria_label(current.clone())
                        .child(current),
                )
                // An svg paints only with a text colour of its own; it does not inherit one.
                .child(
                    svg()
                        .flex_none()
                        .path(IconName::ChevronDown.path())
                        .size(SELECT_CHEVRON)
                        .text_color(cx.theme().muted_foreground)
                        .id(chevron_id)
                        .test_support(),
                ),
        )
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, window, _| {
            // A list that fits never scrolls, so moving to the checked row cannot cut the first.
            let height = window.window_bounds().get_bounds().size.height;
            let scrolls = menu_may_overflow(labels.len(), height, window.rem_size());
            menu = checks_right(menu.scrollable(scrolls));
            for (ix, label) in labels.iter().enumerate() {
                let on_pick = Rc::clone(&on_pick);
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(ix == selected)
                        .on_click(move |_, window, cx| on_pick(ix, window, cx)),
                );
            }
            menu
        })
}

/// Whether the strip `scroll` tracks was wider than its box when last laid out.
pub fn strip_overflows(scroll: &ScrollHandle) -> bool {
    scroll.max_offset().x > px(0.)
}

/// A wheel handler for a kit tab strip, which scrolls only sideways: a purely vertical
/// trackpad swipe moves `handle` along x by the same amount, clamped to the strip. A mouse
/// wheel is the kit strip's own, and events with an x part are left to its scroller.
pub(crate) fn wheel_sideways(
    handle: &ScrollHandle,
) -> impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static {
    let handle = handle.clone();
    move |event, window, cx| {
        let delta = event.delta.pixel_delta(window.line_height());
        if !event.delta.precise() || delta.x != px(0.) || delta.y == px(0.) {
            return;
        }
        let mut offset = handle.offset();
        let old = offset.x;
        offset.x = (old + delta.y).clamp(-handle.max_offset().x, px(0.));
        if offset.x == old {
            return;
        }
        // A strip that moved keeps the wheel from the scrolling page around it, whose
        // listeners run after this one; at either end the wheel bubbles on to the page.
        handle.set_offset(offset);
        cx.stop_propagation();
        window.refresh();
    }
}

/// A wheel handler for a strip inside a scrolling column: the strip moves only on horizontal
/// intent. An x delta is the strip's own scroller's to take; Shift with a vertical wheel is
/// mapped onto x here. Either way the wheel stops at the strip, since the column would read
/// an x delta as vertical. A plain vertical wheel is left to bubble to the column.
pub(crate) fn wheel_on_intent(
    handle: &ScrollHandle,
) -> impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static {
    let handle = handle.clone();
    move |event, window, cx| {
        let delta = event.delta.pixel_delta(window.line_height());
        // A mostly vertical swipe with a little x noise still belongs to the column.
        if delta.x != px(0.) && delta.x.abs() >= delta.y.abs() {
            cx.stop_propagation();
            return;
        }
        if !event.modifiers.shift || delta.y == px(0.) {
            return;
        }
        let mut offset = handle.offset();
        let old = offset.x;
        offset.x = (old + delta.y).clamp(-handle.max_offset().x, px(0.));
        if offset.x == old {
            return;
        }
        handle.set_offset(offset);
        cx.stop_propagation();
        window.refresh();
    }
}

/// Whether the column `scroll` tracks has content below its viewport, from the last layout.
pub fn more_below(scroll: &ScrollHandle) -> bool {
    let max = scroll.max_offset().y;
    max > px(1.) && scroll.offset().y > -max + px(1.)
}

/// The quiet cue that a column scrolls: a fade into the background along its bottom edge
/// (id `id`) while content lies below, plus a marker that asks one more frame when this
/// frame's layout disagrees with what was drawn. Add both inside the column's `relative()`
/// wrapper, after the column.
pub fn scroll_cue(id: &'static str, scroll: &ScrollHandle, cx: &App) -> Vec<AnyElement> {
    let drawn = more_below(scroll);
    let handle = scroll.clone();
    let watch = canvas(
        move |_, window, _| {
            if more_below(&handle) != drawn {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
    .into_any_element();
    let mut out = vec![watch];
    if drawn {
        let background = cx.theme().background;
        out.push(
            div()
                .id(id)
                .test_support()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(STRIP_FADE_WIDTH)
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(background.opacity(0.), 0.),
                    linear_color_stop(background, 1.),
                ))
                .into_any_element(),
        );
    }
    out
}

/// Whether the box `scroll` tracks is wider than its viewport, from the last layout.
pub fn overflows_sideways(scroll: &ScrollHandle) -> bool {
    scroll.max_offset().x > px(1.)
}

/// The cue that a box scrolls sideways: a thin always-visible scrollbar (id `id`) under it
/// while it overflows, plus a marker that asks one more frame when layout disagrees with what
/// was drawn. Visible wherever the columns end. Add both as children of the box's wrapper, after the box.
pub fn scroll_bar_x(id: &'static str, scroll: &ScrollHandle) -> Vec<AnyElement> {
    let drawn = overflows_sideways(scroll);
    let handle = scroll.clone();
    let watch = canvas(
        move |_, window, _| {
            if overflows_sideways(&handle) != drawn {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
    .into_any_element();
    let mut out = vec![watch];
    if drawn {
        out.push(
            div()
                .id(id)
                .test_support()
                .relative()
                .w_full()
                .h(gpui_kit::rems(0.625))
                .flex_none()
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::horizontal(scroll)
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
                )
                .into_any_element(),
        );
    }
    out
}

/// Whether the box `scroll` tracks is taller than its viewport, from the last layout.
pub fn overflows_down(scroll: &ScrollHandle) -> bool {
    scroll.max_offset().y > px(1.)
}

/// `text` as a box that scrolls once it is taller than its caller lets it be: a Tab stop with a
/// ring only then, scrolled by the arrow, page, Home and End keys, with a scrollbar named `bar`.
/// It shrinks inside a column. `key` names its scroll state, which is returned with the box.
pub fn scrolled_text(
    text: Stateful<Div>,
    key: impl Into<ElementId>,
    bar: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> (Div, ScrollHandle) {
    let state = window.use_keyed_state(key, cx, |_, cx| {
        (ScrollHandle::default(), cx.focus_handle())
    });
    let (scroll, focus) = state.read(cx).clone();
    let overflows = overflows_down(&scroll);
    let focus = focus.tab_stop(overflows);
    let focused = focus.is_focused(window);
    let keys = scroll.clone();
    let text = text
        .test_support()
        // A press focuses whatever is tracked, so text that fits is left out: a click on it must
        // not take the keyboard. Text that has focus keeps it when a taller window fits it.
        .when(overflows || focused, |text| text.track_focus(&focus))
        .on_key_down(move |event, window, cx| scroll_text(&keys, event, window, cx))
        .when(overflows, |text| text.pr(crate::style::SCROLLBAR_GUTTER))
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll);
    let frame = v_flex()
        .relative()
        .min_h_0()
        .child(text)
        .children(scroll_bar_y(bar, &scroll))
        .when(focused, |frame| {
            frame.child(div().absolute().inset_0().focus_ring_style(window, cx))
        });
    (frame, scroll)
}

// Up and Down scroll the text by a line, the page keys by a little less than the box, so the
// last line read stays in sight, and Home and End go to the ends.
fn scroll_text(scroll: &ScrollHandle, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.modifiers.modified() || !overflows_down(scroll) {
        return;
    }
    let line = window.line_height();
    let page = scroll.bounds().size.height * 0.9;
    let end = -scroll.max_offset().y;
    let mut offset = scroll.offset();
    let y = match event.keystroke.key.as_str() {
        "up" => offset.y + line,
        "down" => offset.y - line,
        "pageup" => offset.y + page,
        "pagedown" => offset.y - page,
        "home" => px(0.),
        "end" => end,
        _ => return,
    };
    cx.stop_propagation();
    offset.y = y.clamp(end, px(0.));
    scroll.set_offset(offset);
    window.refresh();
}

/// The cue that a box scrolls down: an always-visible scrollbar (id `id`) over its right edge
/// while it overflows, plus a marker that asks one more frame when layout disagrees with what
/// was drawn. It overlays the box and takes no layout; the box keeps `SCROLLBAR_GUTTER` of
/// right padding. Add both as children of the box's `relative()` wrapper, after the box.
pub fn scroll_bar_y(id: impl Into<ElementId>, scroll: &ScrollHandle) -> Vec<AnyElement> {
    let drawn = overflows_down(scroll);
    let handle = scroll.clone();
    let watch = canvas(
        move |_, window, _| {
            if overflows_down(&handle) != drawn {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
    .into_any_element();
    let mut out = vec![watch];
    if drawn {
        out.push(
            div()
                .id(id.into())
                .test_support()
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .w(crate::style::SCROLLBAR_GUTTER)
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::vertical(scroll)
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
                )
                .into_any_element(),
        );
    }
    out
}

/// A zero-size marker drawn after a strip that rendered assuming `assumed` overflow: once
/// layout shows otherwise, it asks the view for another frame so the menu follows.
pub fn overflow_watch(scroll: &ScrollHandle, assumed: bool) -> impl IntoElement {
    let scroll = scroll.clone();
    canvas(
        move |_, window, _| {
            if strip_overflows(&scroll) != assumed {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
}

/// Keeps a scrolling strip's chosen item wholly in view. A zero-size marker drawn after the
/// strip reads that frame's layout; when the item, its place or the strip's width changed,
/// an item outside the viewport is scrolled to and one more frame asked for. A wheel scroll
/// changes none of these, so the user's own scroll is left alone.
#[derive(Clone, Default)]
pub struct Reveal {
    seen: Rc<Cell<Option<RevealKey>>>,
    // The offset of the frame before while a check waits for the strip to hold still.
    settling: Rc<Cell<Option<Pixels>>>,
    // Set while a scroll was held back because the pointer rests on the strip after a click.
    held: Rc<Cell<bool>>,
    // A click on the item is waiting for the request it causes, and that request came from one.
    clicked: Rc<Cell<bool>>,
    by_click: Rc<Cell<bool>>,
    snap_left: bool,
}

// The layout a check last saw: the item, the viewport width, and the item's unscrolled
// place in it.
#[derive(Clone, Copy, PartialEq)]
struct RevealKey {
    item: usize,
    viewport: Pixels,
    range: Pixels,
    left: Pixels,
    width: Pixels,
}

impl Reveal {
    /// A reveal that also, once the strip holds still after a check, scrolls a tab cut by the
    /// strip's left edge whole, or wholly out of view when whole would cut the chosen item.
    pub fn whole_at_left() -> Reveal {
        Reveal {
            snap_left: true,
            ..Reveal::default()
        }
    }

    /// Checks the item again on the next frame, as for a newly chosen one.
    pub fn request(&self) {
        self.seen.set(None);
        self.by_click.set(self.clicked.take());
    }

    /// Marks the next request as caused by a click on the item, so the pointer holds it.
    pub fn clicked(&self) {
        self.clicked.set(true);
    }

    /// Whether a check is owed: requested, not yet run on a laid-out item, or held back
    /// until the pointer leaves the chosen item.
    pub fn pending(&self) -> bool {
        self.seen.get().is_none() || self.held.get()
    }

    /// The marker that keeps item `ix` of the strip `scroll` tracks in view; draw it after
    /// the strip so the strip is measured first.
    pub fn watch(&self, scroll: &ScrollHandle, ix: usize) -> impl IntoElement + use<> {
        self.watch_strip(scroll, ix, usize::MAX)
    }

    /// As `watch`, for a strip of `items` tabs whose scroll may hold more children after
    /// them, such as the kit's trailing spacer, so only the tabs decide where fades show.
    pub fn watch_strip(
        &self,
        scroll: &ScrollHandle,
        ix: usize,
        items: usize,
    ) -> impl IntoElement + use<> {
        self.watch_strip_under_pointer(scroll, ix, items, false)
    }

    /// As `watch_strip`, told whether the pointer rests on the strip. When a click on an item
    /// chose it, the strip holds still while the pointer stays on it, so nothing moves under
    /// the pointer, not even a close button; what that holds back runs once the pointer leaves.
    pub fn watch_strip_under_pointer(
        &self,
        scroll: &ScrollHandle,
        ix: usize,
        items: usize,
        pointer_on_strip: bool,
    ) -> impl IntoElement + use<> {
        let (seen, settling, held, scroll) = (
            Rc::clone(&self.seen),
            Rc::clone(&self.settling),
            Rc::clone(&self.held),
            scroll.clone(),
        );
        let (clicked, by_click) = (Rc::clone(&self.clicked), Rc::clone(&self.by_click));
        let snap_left = self.snap_left;
        canvas(
            move |_, window, _| {
                let viewport = scroll.bounds();
                let Some(item) = scroll.bounds_for_item(ix) else {
                    return;
                };
                let fade = resolve(STRIP_FADE_WIDTH, window);
                // After a click the strip keeps its offset while the pointer rests on it.
                let x = scroll.offset().x;
                // A click that chose nothing new leaves no request to claim it.
                clicked.set(false);
                let keep = (pointer_on_strip && by_click.get()).then_some((x, x));
                if keep.is_none() {
                    by_click.set(false);
                }
                if held.get() && keep.is_none() {
                    held.set(false);
                    seen.set(None);
                }
                let kept = |want: Pixels| keep.map_or(want, |(lo, hi)| want.max(lo).min(hi));
                let key = RevealKey {
                    item: ix,
                    viewport: viewport.size.width,
                    range: scroll.max_offset().x,
                    left: item.left() - viewport.left(),
                    width: item.size.width,
                };
                if seen.replace(Some(key)) == Some(key) {
                    // The kit's own click reveal glides over several frames; once the strip
                    // holds still, no tab is left as a sliver at its left edge.
                    let Some(last) = settling.get() else { return };
                    let now = scroll.offset().x;
                    if (now - last).abs() >= px(1.) {
                        settling.set(Some(now));
                        window.request_animation_frame();
                        return;
                    }
                    settling.set(None);
                    if let Some(want) = left_edge_snap(&scroll, ix, items, fade) {
                        // Part of a snap would still leave a sliver, so a held one waits whole.
                        if (kept(want) - want).abs() >= px(1.) {
                            held.set(true);
                            return;
                        }
                        scroll.set_offset(gpui_kit::point(want, scroll.offset().y));
                        window.request_animation_frame();
                    }
                    return;
                }
                if snap_left {
                    settling.set(Some(scroll.offset().x));
                    window.request_animation_frame();
                }
                // Scroll the least that shows the item: stay put when it lies whole, align the
                // edge it is cut at clear of that edge's fade otherwise, and an item wider
                // than the strip on its left edge past the fade. "Whole" means clear of the fades
                // now shown, unless the item cannot fit between them: it then keeps the raw
                // viewport test, so the two edges never trade places. A pixel of slack absorbs
                // layout rounding.
                let (left, right) = (item.left() + x, item.right() + x);
                let (vl, vr) = (viewport.left(), viewport.right());
                let fits = item.size.width <= viewport.size.width - fade * 2.;
                let shown_left = if fits && x < -px(1.) { fade } else { px(0.) };
                let shown_right = if fits && x > -scroll.max_offset().x + px(1.) {
                    fade
                } else {
                    px(0.)
                };
                let wide = item.size.width > viewport.size.width;
                let want = if wide || left < vl + shown_left - px(1.) {
                    vl + fade - item.left()
                } else if right > vr - shown_right + px(1.) {
                    vr - fade - item.right()
                } else {
                    return;
                };
                let want = want.clamp(-scroll.max_offset().x, px(0.));
                if (kept(want) - want).abs() >= px(1.) {
                    held.set(true);
                }
                let want = kept(want);
                if (want - x).abs() >= px(1.) {
                    scroll.set_offset(gpui_kit::point(want, scroll.offset().y));
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// The marker that keeps the focused item `focused` of the strip `scroll` tracks in view,
    /// for a reveal kept apart from the chosen item's. With no item focused it draws nothing
    /// and resets, so the next focus that lands in the strip is checked afresh.
    pub fn watch_focused(
        &self,
        scroll: &ScrollHandle,
        focused: Option<usize>,
    ) -> Option<impl IntoElement + use<>> {
        let Some(ix) = focused else {
            self.request();
            return None;
        };
        Some(self.watch(scroll, ix))
    }
}

// The offset that leaves no tab cut by the strip's left edge while item `chosen` stays clear
// of the fades: the last tab starting past that edge, cut or scrolled out by a click's peek,
// brought back whole, else a cut one hidden wholly. Bringing it back first means the strip
// never parks a blank gap under its left fade. None when no tab starts past the edge or no
// move keeps the chosen item whole. The first `items` children are the tabs.
fn left_edge_snap(
    scroll: &ScrollHandle,
    chosen: usize,
    items: usize,
    fade: Pixels,
) -> Option<Pixels> {
    let (view, x, max) = (scroll.bounds(), scroll.offset().x, scroll.max_offset().x);
    let item = scroll.bounds_for_item(chosen)?;
    let items: Vec<_> = (0..items)
        .map_while(|ix| scroll.bounds_for_item(ix))
        .collect();
    let (first, last) = (items.first()?, items.last()?);
    let (edge_ix, edge) = items
        .iter()
        .enumerate()
        .rfind(|(_, b)| b.left() + x < view.left() - px(1.))?;
    if edge_ix >= chosen {
        return None;
    }
    // The chosen item keeps clear only of the fades drawn at that offset: a fade shows on a
    // side only while the end item lies past it, as the strip's fades decide.
    let keeps_chosen = |at: Pixels| {
        let (left, right) = (item.left() + at, item.right() + at);
        let room_left = if first.left() + at < view.left() - px(1.) {
            fade
        } else {
            px(0.)
        };
        let room_right = if last.right() + at > view.right() + px(1.) {
            fade
        } else {
            px(0.)
        };
        left >= view.left() + room_left - px(1.) && right <= view.right() - room_right + px(1.)
    };
    let cut = edge.right() + x > view.left() + px(1.);
    let show = view.left() - edge.left();
    let hide = cut.then(|| view.left() - edge.right());
    std::iter::once(show)
        .chain(hide)
        .map(|at| at.clamp(-max, px(0.)))
        .find(|at| {
            let (left, right) = (edge.left() + *at, edge.right() + *at);
            let whole_or_gone = right <= view.left() + px(1.) || left >= view.left() - px(1.);
            whole_or_gone && keeps_chosen(*at)
        })
}

/// The strip's own gap, the space between the last two of its `items` from the last layout;
/// nothing before any layout or with fewer than two items.
pub fn strip_gap(scroll: &ScrollHandle, items: usize) -> Pixels {
    let at = |ix: usize| scroll.bounds_for_item(ix);
    let (Some(last), Some(prev)) = (
        items.checked_sub(1).and_then(at),
        items.checked_sub(2).and_then(at),
    ) else {
        return px(0.);
    };
    (last.left() - prev.right()).max(px(0.))
}

/// Where one part of each strip item, such as a tab's name, lay along the strip as of the
/// last frame, unscrolled, by item index.
#[derive(Clone, Default)]
pub struct PartSpans(Rc<RefCell<HashMap<usize, (Pixels, Pixels)>>>);

impl PartSpans {
    /// A marker that records the span of the part it fills, for item `ix` of the strip
    /// `scroll` tracks; put it in that part, which must be `relative()`.
    pub fn marker(&self, scroll: &ScrollHandle, ix: usize) -> impl IntoElement + use<> {
        let (spans, scroll) = (Rc::clone(&self.0), scroll.clone());
        canvas(
            move |bounds, window, _| {
                let x = scroll.offset().x;
                let span = (bounds.left() - x, bounds.right() - x);
                // A part that moved within its item redraws once, so what reads it is current.
                if spans.borrow_mut().insert(ix, span) != Some(span) {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// The recorded span of item `ix`'s part, if it has been drawn.
    pub fn get(&self, ix: usize) -> Option<(Pixels, Pixels)> {
        self.0.borrow().get(&ix).copied()
    }
}

/// Fades over a sideways strip's edges while items lie beyond them. The fades sit over the
/// strip's scroll viewport only, placed from the previous frame's layout like the overflow
/// chevron; they take no mouse input, so clicks reach the items beneath.
#[derive(Clone, Default)]
pub struct StripFades(Rc<Cell<FadeLayout>>);

// What the last frame laid out: the wrapper's and viewport's bounds, which edges had items
// beyond them, and the scroll offset, which decides which items may show a close button.
#[derive(Clone, Copy, Default, PartialEq)]
struct FadeLayout {
    host: Bounds<Pixels>,
    view: Bounds<Pixels>,
    edges: (bool, bool),
    offset: Pixels,
}

impl StripFades {
    /// The fades for the strip `scroll` tracks, which holds `items` items, ids `<id>-fade-left`
    /// and `<id>-fade-right`. Add them after the strip inside its `relative()` wrapper.
    pub fn render(
        &self,
        id: &str,
        scroll: &ScrollHandle,
        items: usize,
        cx: &App,
    ) -> Vec<AnyElement> {
        let seen = self.0.get();
        let edges = hidden_edges(scroll, items);
        // The marker measures the wrapper and redraws once when it, the edges or the offset
        // changed after this render, so a resize or a reveal is not left a frame behind.
        let (cell, handle) = (Rc::clone(&self.0), scroll.clone());
        let view = scroll.bounds();
        let drawn = FadeLayout {
            view,
            edges,
            offset: scroll.offset().x,
            ..seen
        };
        let watch = canvas(
            move |host, window, _| {
                let now = FadeLayout {
                    host,
                    view: handle.bounds(),
                    edges: hidden_edges(&handle, items),
                    offset: handle.offset().x,
                };
                cell.set(now);
                if now != drawn {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
        .into_any_element();
        let mut out = vec![watch];
        let host = seen.host;
        if host.size.width <= px(0.) || view.size.width <= px(0.) {
            return out;
        }
        // An empty box over the viewport names it, `<id>-viewport`, for layout checks; the
        // kit's own scroll box carries no findable id.
        out.push(
            div()
                .id(SharedString::from(format!("{id}-viewport")))
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .left(view.left() - host.left())
                .w(view.size.width)
                .into_any_element(),
        );
        let background = cx.theme().background;
        let fade = |side: &str| {
            div()
                .id(SharedString::from(format!("{id}-fade-{side}")))
                .test_support()
                .absolute()
                .top_0()
                .bottom(STRIP_BORDER)
                .w(STRIP_FADE_WIDTH)
        };
        if edges.0 {
            out.push(
                fade("left")
                    .left(view.left() - host.left())
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(background, 0.),
                        linear_color_stop(background.opacity(0.), 1.),
                    ))
                    .into_any_element(),
            );
        }
        if edges.1 {
            out.push(
                fade("right")
                    .right(host.right() - view.right())
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(background.opacity(0.), 0.),
                        linear_color_stop(background, 1.),
                    ))
                    .into_any_element(),
            );
        }
        out
    }
}

// The kit tab bar's bottom border; the fades stop above it so it runs unbroken.
const STRIP_BORDER: Pixels = px(1.);

// Whether the first item starts left of the viewport and the last ends right of it. The
// item bounds are unscrolled, so the offset is added; a pixel of slack absorbs rounding.
// The kit's trailing filler is not an item, so a strip scrolled to its end shows no fade.
fn hidden_edges(scroll: &ScrollHandle, items: usize) -> (bool, bool) {
    if items == 0 {
        return (false, false);
    }
    let (view, x) = (scroll.bounds(), scroll.offset().x);
    let left = scroll
        .bounds_for_item(0)
        .is_some_and(|b| b.left() + x < view.left() - px(1.));
    let right = scroll
        .bounds_for_item(items - 1)
        .is_some_and(|b| b.right() + x > view.right() + px(1.));
    (left, right)
}

/// Whether item `ix` of the strip `scroll` tracks may offer the button in its last `tail`, as
/// of the last layout: that tail lies wholly outside both shown fades, and the item shows
/// whole or at least `readable` of its `name`, an unscrolled span (the whole item when
/// unknown), so the button never sits beside an unread name. True before any layout, so
/// nothing is held back that was never measured.
pub fn tail_clear_of_fades(
    scroll: &ScrollHandle,
    items: usize,
    ix: usize,
    tail: Pixels,
    fade: Pixels,
    readable: Pixels,
    name: Option<(Pixels, Pixels)>,
) -> bool {
    let Some(item) = scroll.bounds_for_item(ix) else {
        return true;
    };
    let (hidden_left, hidden_right) = hidden_edges(scroll, items);
    let (view, x) = (scroll.bounds(), scroll.offset().x);
    let from = view.left() + if hidden_left { fade } else { px(0.) };
    let to = view.right() - if hidden_right { fade } else { px(0.) };
    let (start, end) = (item.left() + x, item.right() + x);
    let whole = start >= view.left() - px(1.) && end <= view.right() + px(1.);
    let (left, right) = name.map_or((start, end), |(l, r)| (l + x, r + x));
    let shown = right.min(view.right()) - left.max(view.left());
    end - tail >= from - px(1.) && end <= to + px(1.) && (whole || shown >= readable)
}

/// The key context of a [`Segmented`] track, where its keys bind.
pub const SEGMENTED_CONTEXT: &str = "Segmented";

actions!(
    segmented,
    [
        /// Chooses the focused segment.
        ActivateSegment,
        /// Chooses and focuses the next segment, wrapping at the end.
        NextSegment,
        /// Chooses and focuses the previous segment, wrapping at the start.
        PrevSegment
    ]
);

/// The callback a [`Segmented`] row shares among its buttons.
type OnSelect = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// A row of choices where exactly one is current; see [`segmented`].
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    options: Vec<SharedString>,
    selected: usize,
    on_select: OnSelect,
    ids: Vec<ElementId>,
    tips: Vec<(SharedString, SharedString)>,
}

/// A row of ghost buttons, one per option, ids `0..n` inside `id` unless [`Segmented::ids`]
/// names them; the `selected` one sits on a raised, edged fill and reports itself toggled. A click
/// calls `on_select(ix)`, as do Enter and Space on a focused segment; the arrow keys choose
/// and focus a neighbour.
pub fn segmented(
    id: impl Into<ElementId>,
    options: impl IntoIterator<Item = impl Into<SharedString>>,
    selected: usize,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Segmented {
    Segmented {
        id: id.into(),
        options: options.into_iter().map(Into::into).collect(),
        selected,
        on_select: Rc::new(on_select),
        ids: Vec::new(),
        tips: Vec::new(),
    }
}

impl Segmented {
    /// Gives segment `ix` the element id `ids[ix]` instead of `ix`; focus and arrow keys follow it.
    pub fn ids(mut self, ids: impl IntoIterator<Item = impl Into<ElementId>>) -> Self {
        self.ids = ids.into_iter().map(Into::into).collect();
        self
    }

    /// Gives segment `ix` the hover text `tips[ix].1`, found by tests as element `tips[ix].0`.
    pub fn tooltips(
        mut self,
        tips: impl IntoIterator<Item = (impl Into<SharedString>, impl Into<SharedString>)>,
    ) -> Self {
        self.tips = tips
            .into_iter()
            .map(|(id, text)| (id.into(), text.into()))
            .collect();
        self
    }
}

/// The fill of a segment: `popover` when selected, transparent otherwise. It never reads as
/// focus or brand; the selected segment's edge carries the contrast.
pub fn segment_fill(selected: bool, cx: &App) -> Hsla {
    if selected {
        cx.theme().popover
    } else {
        transparent_black()
    }
}

/// The 1 px edge around the selected segment: the control outline colour, which clears 3:1 on
/// the track and the raised fill where the fill alone does not. Unselected segments have none.
pub fn segment_edge(selected: bool, cx: &App) -> Option<Hsla> {
    selected.then(|| cx.theme().input)
}

/// A tab for an app strip, held at `tab_strip_height`: the kit sets a height of its own, which
/// the minimum and maximum bound.
pub fn strip_tab(cx: &App) -> Tab {
    let density = settings::density(cx);
    let height = tab_strip_height(density, zoom::current(cx));
    Tab::new()
        .min_h(height)
        .max_h(height)
        // At the cap the kit's content is taller than the tab, and would hang from its top.
        .when(height == strip_cap(density), |tab| tab.content_center())
}

/// The app's underline tab strip: `TabBar::new(id).underline()` at the density's tab size.
/// Callers add `Tab` children, the selected index, `on_click`, scroll tracking and suffixes.
pub fn tab_strip(id: impl Into<ElementId>, cx: &App) -> TabBar {
    TabBar::new(id)
        .underline()
        .with_size(tab_size(settings::density(cx)))
        // The kit's own trailing space may shrink away in an overflowing strip; a fixed one
        // keeps the room past the last tab that scrolling to the end relies on.
        .last_empty_space(div().flex_none().w_3())
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::FocusableExt as _;
        // The track keeps each segment's focus handle and hands it to the kit button, so the
        // track's key handlers can tell which segment holds focus and move it to a neighbour.
        let ids: Vec<ElementId> = (0..self.options.len())
            .map(|ix| self.ids.get(ix).cloned().unwrap_or(ix.into()))
            .collect();
        let handles: Rc<[FocusHandle]> = window.with_id(self.id.clone(), |window| {
            ids.iter()
                .map(|id| {
                    window
                        .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
                        .read(cx)
                        .clone()
                })
                .collect()
        });
        let t = cx.theme();
        let (fg, muted, radius, ring) = (t.foreground, t.muted_foreground, t.radius, t.ring);
        let track = t.muted;
        let focused = {
            let handles = Rc::clone(&handles);
            move |window: &Window| handles.iter().position(|h| h.is_focused(window))
        };
        // An arrow steps from the focused segment, wrapping, then chooses and focuses it.
        let step = {
            let (handles, on_select, focused) = (
                Rc::clone(&handles),
                Rc::clone(&self.on_select),
                focused.clone(),
            );
            move |forward: bool, window: &mut Window, cx: &mut App| {
                let n = handles.len();
                let Some(ix) = focused(window) else { return };
                let to = if forward {
                    (ix + 1) % n
                } else {
                    (ix + n - 1) % n
                };
                window.focus(&handles[to], cx);
                on_select(&to, window, cx);
            }
        };
        let step = Rc::new(step);
        let buttons = self
            .options
            .into_iter()
            .zip(ids)
            .enumerate()
            .map(|(ix, (label, id))| {
                let sel = ix == self.selected;
                let on_select = Rc::clone(&self.on_select);
                // `selected` stops the kit painting its hover over the current choice.
                let button = Button::new(id)
                    .focus_ring(false)
                    .track_focus(&handles[ix])
                    .ghost()
                    .label(label)
                    .toggled(sel)
                    .selected(sel)
                    .on_click(move |_, window, cx| on_select(&ix, window, cx));
                let button = if sel {
                    button.bg(segment_fill(true, cx)).text_color(fg)
                } else {
                    button.text_color(muted)
                };
                // The edge floats over the button so the segment keeps a ghost button's size; a
                // segment Tab reached draws it in the ring colour instead.
                let ringed = crate::focus_mode::is_keyboard(cx) && handles[ix].is_focused(window);
                let edge = ringed
                    .then_some(ring)
                    .or(segment_edge(sel, cx))
                    .map(|edge| {
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(radius)
                            .border_1()
                            .border_color(edge)
                    });
                // The kit button's own tooltip is not findable, so a hint rides on a wrapper.
                match (self.tips.get(ix).cloned(), edge) {
                    (Some((tip_id, text)), edge) => div()
                        .id(("segment-tip", ix))
                        .tooltip(text_tooltip(tip_id, text))
                        .relative()
                        .child(button)
                        .children(edge)
                        .into_any_element(),
                    (None, Some(edge)) => div()
                        .relative()
                        .child(button)
                        .child(edge)
                        .into_any_element(),
                    (None, None) => button.into_any_element(),
                }
            });
        // The track hugs its segments; `form-control` is a flex row, so it keeps its content width.
        let on_select = Rc::clone(&self.on_select);
        let (next, prev) = (Rc::clone(&step), step);
        h_flex()
            .id(self.id)
            .test_support()
            .key_context(SEGMENTED_CONTEXT)
            .on_action(move |_: &ActivateSegment, window, cx| {
                if let Some(ix) = focused(window) {
                    on_select(&ix, window, cx);
                }
            })
            .on_action(move |_: &NextSegment, window, cx| next(true, window, cx))
            .on_action(move |_: &PrevSegment, window, cx| prev(false, window, cx))
            .flex_none()
            .gap(SPACE_1)
            .p(px(2.))
            .rounded(RADIUS)
            .bg(track)
            .children(buttons)
    }
}

/// The callback a [`Checkbox`] calls with the requested value.
type OnToggle = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// A checkbox; see [`checkbox`].
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    checked: bool,
    disabled: bool,
    label: Option<SharedString>,
    name: Option<SharedString>,
    tooltip: Option<SharedString>,
    tab_stop: bool,
    on_click: Option<OnToggle>,
    /// Drawn with a dash instead of a tick: some of what the box stands for is on.
    mixed: bool,
    /// Drawn as a lock icon instead of a box; see [`lock_toggle`].
    lock: bool,
    /// Takes keyboard focus when drawn, for a box standing where focus just was.
    take_focus: bool,
    /// Drawn round with a dot instead of a tick: one choice among its neighbours.
    radio: bool,
}

/// A controlled checkbox with the kit control's behaviour (click, Enter and Space toggle; a
/// click never takes focus; Tab reaches it unless `tab_stop(false)`) and a neutral look
/// from [`checkbox_look`]. `on_click` receives the requested value, `!checked`.
pub fn checkbox(id: impl Into<ElementId>, checked: bool) -> Checkbox {
    Checkbox {
        id: id.into(),
        checked,
        disabled: false,
        label: None,
        name: None,
        tooltip: None,
        tab_stop: true,
        on_click: None,
        mixed: false,
        lock: false,
        take_focus: false,
        radio: false,
    }
}

/// A [`Checkbox`] drawn as a lock icon with no visible text and the accessibility label
/// "Secret"; ids, keys, focus and `on_click(&!on)` as `checkbox`.
pub fn lock_toggle(id: impl Into<ElementId>, on: bool) -> Checkbox {
    Checkbox {
        lock: true,
        ..checkbox(id, on)
    }
}

/// The icon a lock toggle paints; see [`lock_look`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LockLook {
    /// `Lock` when on, `LockOpen` when off.
    pub icon: IconName,
    /// The icon's colour.
    pub color: Hsla,
    /// The control's opacity.
    pub opacity: f32,
    /// A 1px outline in this colour, drawn only by an enabled on lock in high contrast.
    pub outline: Option<Hsla>,
    /// The filled box behind the glyph: set for every secret (on) lock, never for an off one.
    /// A disabled one in high contrast is filled with the grey, the `border` token leaned toward `foreground`. The kit has only
    /// outline lock glyphs, so the fill is what makes a secret read as solid.
    pub fill: Option<Hsla>,
}

/// The opacity of a control: 1 when enabled, `DISABLED_OPACITY` when disabled, and 1 for a
/// disabled one in a high-contrast theme, where the half-opacity glyph falls under 4.5:1 and
/// the look itself carries the disabled cue.
pub(crate) fn control_opacity(disabled: bool, cx: &App) -> f32 {
    if disabled && !full_strength(cx) {
        DISABLED_OPACITY
    } else {
        1.
    }
}

/// An on lock is an inverted chip: a `Lock` in `background` on a `foreground` fill, which
/// stands out from any surface; an off lock is a bare `LockOpen` in `muted_foreground`.
/// Disabled dims the whole control to `DISABLED_OPACITY`. In a high-contrast theme, where it
/// cannot dim, a disabled on lock is a grey chip instead (a `Lock` in whichever of
/// `foreground` and `background` reads better on that grey), and a disabled off lock's glyph
/// leans toward `background`. Only the enabled on lock is outlined.
pub fn lock_look(on: bool, disabled: bool, cx: &App) -> LockLook {
    let t = cx.theme();
    let high = full_strength(cx);
    let (icon, color, fill) = if on && disabled && high {
        // The bare border token is under 3:1 on HC Dark's popover, so lean it toward the text.
        let grey = t.border.blend(t.foreground.opacity(0.15));
        let glyph = if luminance_ratio(t.foreground, grey) >= luminance_ratio(t.background, grey) {
            t.foreground
        } else {
            t.background
        };
        (IconName::Lock, glyph, Some(grey))
    } else if on {
        (IconName::Lock, t.background, Some(t.foreground))
    } else if disabled && high {
        // Dimmer than the enabled off glyph, yet still 4.5:1 on every surface.
        let dim = t.muted_foreground.blend(t.background.opacity(0.25));
        (IconName::LockOpen, dim, None)
    } else {
        (IconName::LockOpen, t.muted_foreground, None)
    };
    // A disabled lock never carries an edge, so it can never out-weigh the enabled one.
    let outline = (high && on && !disabled).then_some(t.input);
    LockLook {
        icon,
        color,
        opacity: control_opacity(disabled, cx),
        outline,
        fill,
    }
}

/// A colour from text that may come from a file: `#rgb`, `#rrggbb` or `#rrggbbaa` in ASCII hex,
/// the `#` optional; anything else is `None`.
pub fn parse_color(text: &str) -> Option<Hsla> {
    // The kit's parser slices by byte offset, so non-ASCII text of a valid length would panic
    // inside it; only plain hex digits ever reach it.
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    Hsla::parse_hex(&full).ok()
}

/// The WCAG contrast ratio of two colours, ignoring alpha.
pub fn luminance_ratio(a: Hsla, b: Hsla) -> f32 {
    let lum = |c: Hsla| {
        let c = c.to_rgb();
        let ch = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// How a popup menu entry is drawn beyond the kit's own muted colour for a disabled one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuItemLook {
    /// Whether the label is set in italics.
    pub italic: bool,
}

/// The look of a menu entry, `disabled` or not.
pub fn menu_item_look(disabled: bool, cx: &App) -> MenuItemLook {
    MenuItemLook {
        italic: disabled && full_strength(cx),
    }
}

/// `el` with the disabled-menu cue applied: italics in the muted foreground where
/// [`menu_item_look`] asks for it, `el` untouched elsewhere.
pub fn menu_label_cue<E: gpui_kit::Styled>(el: E, cx: &App) -> E {
    if menu_item_look(true, cx).italic {
        el.italic().text_color(cx.theme().muted_foreground)
    } else {
        el
    }
}

/// The label of a menu the OS draws, which takes text only: a disabled entry in a
/// high-contrast theme gets an "(unavailable)" marker where the other menus use italics.
pub fn native_menu_label(label: &'static str, disabled: bool, cx: &App) -> SharedString {
    if menu_item_look(disabled, cx).italic {
        format!("{label} (unavailable)").into()
    } else {
        label.into()
    }
}

/// A menu entry labelled `label`, drawn per [`menu_item_look`]. Where the look adds nothing it
/// is the kit's own item; otherwise an element item carrying [`menu_label_cue`].
pub fn menu_item(label: impl Into<SharedString>, disabled: bool, cx: &App) -> PopupMenuItem {
    let label: SharedString = label.into();
    if !menu_item_look(disabled, cx).italic {
        return PopupMenuItem::new(label).disabled(disabled);
    }
    PopupMenuItem::element(move |_, cx| {
        menu_label_cue(div(), cx)
            .id(label.clone())
            .test_support()
            .aria_label(label.clone())
            .child(label.clone())
    })
    .disabled(true)
}

/// The key context stack a sidebar row's menu looks its key hints up in.
pub const SIDEBAR_ROW_KEYS: &[&str] = &[SHELL_CONTEXT, "Sidebar", "Tree"];

/// The first keystroke bound to `action` with focus inside the `stack` of key contexts,
/// outermost first, read from the live keymap: the binding that would win there, unless
/// another action takes its keys.
pub fn key_in(action: &dyn Action, stack: &[&str], cx: &App) -> Option<Keystroke> {
    let stack: Vec<KeyContext> = (stack.iter())
        .filter_map(|c| KeyContext::parse(c).ok())
        .collect();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).rev().find(|b| {
        let (found, _) = keymap.bindings_for_input(b.keystrokes(), &stack);
        found.first().is_some_and(|f| f.action().partial_eq(action))
    })?;
    binding
        .keystrokes()
        .first()
        .map(|k| k.as_keystroke().clone())
}

/// The first keystroke the keymap lists for `action` in any context: the key a command shows
/// wherever it is offered, so two surfaces never name different keys for it.
pub fn primary_key(action: &dyn Action, cx: &App) -> Option<Keystroke> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).next()?;
    binding
        .keystrokes()
        .first()
        .map(|k| k.as_keystroke().clone())
}

/// The height a popup menu's rows may take when it opens at `top`: down to the window's
/// margin. Set as the menu's `max_h`, it replaces the kit's half-window cap, so a long menu
/// shows whole where the window has room and scrolls only where it has not.
pub fn menu_room(window: &Window, top: Pixels) -> Pixels {
    (window.viewport_size().height - top - crate::style::POPUP_MARGIN).max(px(0.))
}

/// One right-click menu entry: its label, the action whose bound key shows beside it, and
/// whether it is greyed out, destructive, or opens a new group below a separator.
pub struct MenuLine {
    label: SharedString,
    action: Option<Box<dyn Action>>,
    key: Option<Keystroke>,
    disabled: bool,
    danger: bool,
    group_break: bool,
}

impl MenuLine {
    /// A plain, enabled entry with no key hint.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            action: None,
            key: None,
            disabled: false,
            danger: false,
            group_break: false,
        }
    }

    /// The action whose bound key the entry shows; the click still runs the entry's own handler.
    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        self.action = Some(action);
        self
    }

    /// Shows `key` as the entry's hint in place of the key its action has where the menu opened.
    pub fn key(mut self, key: Option<Keystroke>) -> Self {
        self.key = key;
        self
    }

    /// Greys the entry out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draws the label in the danger colour, for an entry that destroys what it acts on.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Puts a separator above the entry.
    pub fn group_break(mut self, group_break: bool) -> Self {
        self.group_break = group_break;
        self
    }

    /// Appends the entry to `menu`, after a separator when it opens a group. A plain entry is
    /// the kit's own item, whose key hint the kit finds along the menu's trigger; a drawn one
    /// (danger, a fixed key, or greyed out in a high-contrast theme) shows its fixed key or
    /// reads its key for `keys_in` itself.
    pub fn add_to(
        self,
        menu: PopupMenu,
        keys_in: &'static [&'static str],
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> PopupMenu {
        let menu = if self.group_break {
            menu.separator()
        } else {
            menu
        };
        let MenuLine {
            label,
            action,
            key,
            disabled,
            danger,
            ..
        } = self;
        let cue = menu_item_look(disabled, cx).italic;
        if !danger && !cue && key.is_none() {
            let item = PopupMenuItem::new(label).disabled(disabled);
            let item = match action {
                Some(action) => item.action(action),
                None => item,
            };
            return menu.item(item.on_click(on_click));
        }
        let item = PopupMenuItem::element(move |_, cx| {
            let text = div();
            let text = if disabled {
                menu_label_cue(text, cx)
            } else if danger {
                text.text_color(cx.theme().danger)
            } else {
                text
            };
            let key = (key.clone())
                .or_else(|| (action.as_ref()).and_then(|a| key_in(a.as_ref(), keys_in, cx)));
            h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .justify_between()
                .child(
                    text.id(label.clone())
                        .test_support()
                        .aria_label(label.clone())
                        .child(label.clone()),
                )
                .children(key.map(|k| {
                    Kbd::new(k)
                        .p_0()
                        .flex_nowrap()
                        .border_0()
                        .bg(gpui_kit::transparent_white())
                }))
        });
        menu.item(item.disabled(disabled).on_click(on_click))
    }
}

impl Checkbox {
    /// A disabled box ignores clicks and keys and leaves the tab order.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Text beside the box, also its accessibility label.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The accessibility label alone, for a box whose row already shows the text; set beside a
    /// visible `label`, it replaces that label as the name.
    pub fn accessible_name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Draw a dash in an unchecked box; the click still asks for `!checked`.
    pub fn mixed(mut self, mixed: bool) -> Self {
        self.mixed = mixed;
        self
    }

    /// A tooltip shown on hover.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Called with the requested value when the box is clicked or toggled by key.
    pub fn on_click(mut self, f: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    /// Moves keyboard focus to the box when it is drawn; a row that moved carries focus this way.
    pub fn take_focus(mut self, take: bool) -> Self {
        self.take_focus = take;
        self
    }

    /// Whether Tab stops on the box; true by default.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// Draw a round mark with a dot when checked, for a box that picks one of several rows;
    /// clicks and keys behave as for any checkbox.
    pub fn radio(mut self, radio: bool) -> Self {
        self.radio = radio;
        self
    }
}

/// The colours a checkbox paints; see [`checkbox_look`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CheckboxLook {
    /// The box's edge.
    pub border: Hsla,
    /// The box's fill.
    pub fill: Hsla,
    /// The tick's colour, `None` when unchecked.
    pub tick: Option<Hsla>,
    /// The box's opacity.
    pub opacity: f32,
}

/// A checkbox's look: the `input` border on the [`field_fill`], a `foreground` tick when
/// checked (`muted_foreground` when also disabled), dimmed to `DISABLED_OPACITY` when
/// disabled, except in a high-contrast theme, where the edge leans toward `background`.
/// Never the accent, so a checked box does not read as focus or brand.
pub fn checkbox_look(checked: bool, disabled: bool, cx: &App) -> CheckboxLook {
    let t = cx.theme();
    let tick = if disabled {
        t.muted_foreground
    } else {
        t.foreground
    };
    // The lighter edge mirrors the standard themes' half-opacity box and keeps 3:1.
    let border = if disabled && full_strength(cx) {
        disabled_edge(cx)
    } else {
        t.input
    };
    CheckboxLook {
        border,
        fill: field_fill(disabled, cx),
        tick: checked.then_some(tick),
        opacity: control_opacity(disabled, cx),
    }
}

/// The colour of a checkbox's mixed-state dash: the colour a tick would take, so the dash reads
/// like one (`muted_foreground` when disabled).
pub fn mixed_dash_color(disabled: bool, cx: &App) -> Hsla {
    let t = cx.theme();
    if disabled {
        t.muted_foreground
    } else {
        t.foreground
    }
}

/// Focus `handle` from inside a draw. Controls drawn earlier in this frame already painted
/// their focus state and a draw ignores refresh requests, so a redraw is queued for after it.
pub fn focus_in_draw(handle: &FocusHandle, window: &mut Window, cx: &mut App) {
    if handle.is_focused(window) {
        return;
    }
    handle.focus(window, cx);
    window.defer(cx, |window, _| window.refresh());
}

impl RenderOnce for Checkbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The base control owns toggling, keys, focus and accessibility; sharing its keyed
        // focus handle tells this render whether to draw the ring.
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        if self.take_focus {
            focus_in_draw(&focus, window, cx);
        }
        let is_focused = focus.is_focused(window);
        let look = checkbox_look(self.checked, self.disabled, cx);
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let checked = self.checked;
        // A lock carries its label for accessibility only, so nothing is drawn beside it.
        let (a11y_label, label) = if self.lock {
            (Some(SharedString::from("Secret")), None)
        } else {
            (self.name.or(self.label.clone()), self.label)
        };
        let labelled = label.is_some();
        let lock = self.lock.then(|| lock_look(checked, self.disabled, cx));
        // Only the lock is an icon without words, so only it shows a name to the keyboard.
        let card = (self.lock)
            .then(|| self.tooltip.clone().or_else(|| a11y_label.clone()))
            .flatten()
            .map(|words| (self.id.clone(), icon_button::Card::new(words)));
        let indicator = CheckboxIndicator::new()
            .checked(checked)
            .disabled(self.disabled)
            .relative()
            .flex_shrink_0()
            .size(CHECKBOX_SIZE);
        let indicator = match lock {
            Some(lock) => indicator
                .opacity(lock.opacity)
                // The fill is an overlay drawn first, so the glyph paints over it.
                .when_some(lock.fill, |d, color| {
                    d.child(div().absolute().inset_0().rounded(RADIUS).bg(color))
                })
                .child(
                    svg()
                        .size_full()
                        .path(lock.icon.path())
                        .text_color(lock.color),
                )
                // The outline is an overlay, so it never changes the icon's size or the layout.
                .when_some(lock.outline, |d, color| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(RADIUS)
                            .border_1()
                            .border_color(color),
                    )
                }),
            None => indicator
                // Centre the box on the label's first line, including when the label wraps.
                .when(labelled, |d| d.mt(CHECKBOX_SIZE * 0.125))
                .border_1()
                .rounded(RADIUS)
                .border_color(look.border)
                .bg(look.fill)
                .opacity(look.opacity)
                // A round mark centres a dot where a box would draw its tick; the empty marker
                // is a test hook naming the shape.
                .when(self.radio, |d| {
                    d.rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id("checkbox-radio")
                                .test_support()
                                .absolute()
                                .size_0(),
                        )
                        .when_some(look.tick, |d, tick| {
                            d.child(div().size(CHECKBOX_SIZE * 0.5).rounded_full().bg(tick))
                        })
                })
                .when_some(look.tick.filter(|_| !self.radio), |d, tick| {
                    d.child(
                        svg()
                            .absolute()
                            .top_px()
                            .left_px()
                            .size_3()
                            .path(IconName::Check.path())
                            .text_color(tick),
                    )
                })
                // Mixed is unchecked, so the dash takes the colour a tick would have.
                .when(self.mixed && !checked, |d| {
                    d.child(
                        svg()
                            .absolute()
                            .top_px()
                            .left_px()
                            .size_3()
                            .path(IconName::Minus.path())
                            .text_color(mixed_dash_color(self.disabled, cx)),
                    )
                }),
        };
        let label = label.map(|label| {
            div()
                .flex_1()
                .overflow_hidden()
                .line_height(relative(1.25))
                .text_color(if self.disabled { muted } else { fg })
                .child(label)
        });
        let parts = ControlParts {
            focused: is_focused,
            indicator: indicator.into_any_element(),
            label: label.map(IntoElement::into_any_element),
            tooltip: self.tooltip,
        };
        // A radio mark uses the kit's radio primitive, which announces a radio button and
        // ignores a click on the picked row, so `on_click` only ever hears `true`.
        if self.radio {
            let base = BaseRadio::new(self.id)
                .key_context(DIALOG_FOOTER_CONTEXT)
                .checked(checked)
                .disabled(self.disabled)
                .tab_stop(self.tab_stop)
                .track_focus(&focus)
                .when_some(a11y_label, |b, label| b.accessibility_label(label))
                .when_some(self.on_click, |b, on_click| {
                    b.on_change(move |_, _, window, cx| {
                        window.prevent_default();
                        on_click(&true, window, cx);
                    })
                });
            return control_frame(base, parts, fg, window, cx).into_any_element();
        }
        // In a dialog, Enter toggles the box as Space does rather than answering the dialog.
        let base = BaseCheckbox::new(self.id)
            .key_context(DIALOG_FOOTER_CONTEXT)
            .checked(checked)
            .disabled(self.disabled)
            .tab_stop(self.tab_stop)
            .track_focus(&focus)
            .when_some(a11y_label, |b, label| b.accessibility_label(label))
            .when_some(self.on_click, |b, on_click| {
                b.on_change(move |_, _, window, cx| {
                    window.prevent_default();
                    on_click(&!checked, window, cx);
                })
            });
        let control = control_frame(base, parts, fg, window, cx);
        match card {
            Some((id, card)) => {
                icon_button::named(id, control, &focus, Some(card), window, cx).into_any_element()
            }
            None => control.into_any_element(),
        }
    }
}

/// What a [`Checkbox`] draws inside its base control, box or radio alike.
struct ControlParts {
    focused: bool,
    indicator: AnyElement,
    label: Option<AnyElement>,
    tooltip: Option<SharedString>,
}

// The layout, focus ring, mark, label and tooltip shared by the box and radio controls.
fn control_frame<E>(base: E, parts: ControlParts, fg: Hsla, window: &Window, cx: &App) -> E
where
    E: gpui_kit::Styled
        + gpui_kit::ParentElement
        + gpui_kit::StatefulInteractiveElement
        + IntoElement,
{
    base.flex()
        .flex_row()
        .items_start()
        .gap_2()
        .line_height(relative(1.))
        .text_size(TEXT_CONTROL)
        .text_color(fg)
        .rounded(RADIUS * 0.5)
        // The marker is absolute and empty, so focusing never shifts the layout.
        .when(parts.focused, |b| {
            b.focus_ring_style(window, cx).child(
                div()
                    .id("checkbox-focus")
                    .test_support()
                    .absolute()
                    .size_0(),
            )
        })
        .child(parts.indicator)
        .children(parts.label)
        // A press never moves focus, as with the kit control.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .when_some(parts.tooltip, |b, text| {
            b.tooltip(self::tooltip(move |window, cx| {
                Tooltip::new(text.clone()).build(window, cx)
            }))
        })
}

/// The key context of a [`dialog_footer`] and of each [`checkbox`], where Enter is unbound so a
/// focused button or checkbox takes it natively instead of the dialog's own Confirm.
pub const DIALOG_FOOTER_CONTEXT: &str = "DialogFooter";

/// The key context of a focusable list inside a dialog, where Enter is the dialog's Confirm again,
/// so the list's own Confirm handler sees it before the dialog does.
pub const DIALOG_LIST_CONTEXT: &str = "DialogList";

/// The key context of a [`dialog_select`], where Enter on the kit select inside opens it.
pub const DIALOG_SELECT_CONTEXT: &str = "DialogSelect";

actions!(
    dialog_select,
    [
        /// Opens the focused kit select inside a dialog, as Down does.
        OpenSelect
    ]
);

/// A kit select's menu height that shows `rows` medium rows without a scroll, in place of the
/// kit's 20 rem cap; the kit still caps the popup to the window. A row is about 1.92 rem, plus
/// the list's padding.
pub fn menu_fits(rows: usize) -> Rems {
    gpui_kit::rems(rows as f32 * 2. + 1.)
}

/// Wraps a kit `Select` that sits in a dialog. The kit select passes its Enter (Confirm) on
/// to the dialog, which answers it; here Enter opens the select as Down does, and stops.
pub fn dialog_select(select: impl IntoElement) -> Div {
    div()
        .key_context(DIALOG_SELECT_CONTEXT)
        .on_action(|_: &OpenSelect, window, cx| {
            window.dispatch_action(Box::new(gpui_kit::base::actions::SelectDown), cx)
        })
        .child(select)
}

/// `dialog` titled `title`, with the app's close button in place of the kit's: the same look
/// and place, the name "Close", the last Tab stop, and Enter, Space or a click run the dialog's
/// cancel (and so its `on_cancel` veto), as the kit's does.
pub fn with_close(dialog: Dialog, title: impl IntoElement) -> Dialog {
    // The kit draws its x half a padding inside the panel, above where the title starts, and
    // the body clips there. The panel's top padding gives up that half to the title, so the x
    // fits inside the body while the title and the gap below it stay put. The title takes the
    // ring's room from the padding too, so the x's keyboard ring clears that clip.
    dialog
        .close_button(false)
        .pt(DIALOG_PADDING - DIALOG_CLOSE_INSET - FOCUS_RING_ROOM)
        .gap(DIALOG_PADDING)
        .title(
            div()
                .id("dialog-title")
                .test_support()
                .relative()
                .w_full()
                .pt(DIALOG_CLOSE_INSET + FOCUS_RING_ROOM)
                .child(title)
                .child(DialogX),
        )
}

/// The close button [`with_close`] puts in a dialog's title.
#[derive(IntoElement)]
struct DialogX;

impl RenderOnce for DialogX {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Cancel is dispatched from a focus node inside the dialog, as the kit's x does, so it
        // reaches this dialog whatever holds focus when the button is pressed.
        let anchor = window
            .use_keyed_state("dialog-x-anchor", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let target = anchor.clone();
        // The footer context unbinds Enter, so the focused button takes it natively instead of
        // the dialog's Confirm; after every other control in Tab order, as the kit's was.
        div()
            .id("dialog-x")
            .key_context(DIALOG_FOOTER_CONTEXT)
            .absolute()
            .top(FOCUS_RING_ROOM)
            .right(-DIALOG_CLOSE_INSET)
            .child(div().absolute().size_0().track_focus(&anchor))
            .child(
                IconButton::new("close")
                    .solid_ring(cx)
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .accessibility_label("Close")
                    .tab_index(1)
                    .on_click(move |_, window, cx| {
                        target.dispatch_action(&gpui_kit::base::actions::Cancel, window, cx)
                    }),
            )
    }
}

/// A dialog's button row; see [`dialog_footer`].
#[derive(IntoElement)]
pub struct DialogFooter {
    hint: Option<AnyElement>,
    buttons: Vec<Button>,
}

/// A dialog's button row, id `dialog-footer`: [hint] then, at the right edge, cancel, others,
/// primary, `SPACE_2` apart, with `DIALOG_FOOTER_GAP` of top padding. Buttons keep their styling.
pub fn dialog_footer(
    cancel: Option<Button>,
    others: impl IntoIterator<Item = Button>,
    primary: Button,
) -> DialogFooter {
    DialogFooter {
        hint: None,
        buttons: cancel.into_iter().chain(others).chain([primary]).collect(),
    }
}

impl DialogFooter {
    /// Muted text or any element on the left, before the flexible space.
    pub fn hint(mut self, hint: impl IntoElement) -> Self {
        self.hint = Some(hint.into_any_element());
        self
    }
}

impl RenderOnce for DialogFooter {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // The flexible hint cell pushes the buttons to the right edge whether or not it holds text.
        // Buttons that do not fit wrap onto rows below, still right-aligned, so the primary ends
        // the last row at the right edge.
        h_flex()
            .id("dialog-footer")
            .key_context(DIALOG_FOOTER_CONTEXT)
            .test_support()
            .w_full()
            .pt(DIALOG_FOOTER_GAP)
            // The footer ends the kit body, which clips flush with its bottom.
            .ring_room(RingSides::BOTTOM)
            .gap(SPACE_2)
            .items_center()
            .flex_wrap()
            .justify_end()
            .child(div().flex_1().children(self.hint))
            .children(self.buttons)
    }
}

/// Whether the element keyed `id` measured narrower than `FORM_STACK_WIDTH` last frame, and a
/// canvas that measures it again. Stacking leaves the width alone, so the answer cannot flip back.
fn narrow_watch(
    id: ElementId,
    window: &mut Window,
    cx: &mut App,
) -> (bool, impl IntoElement + use<>) {
    narrower_than(id, FORM_STACK_WIDTH, window, cx)
}

/// Whether the element keyed `id` measured narrower than `limit` last frame, and an absolute
/// canvas to place in it that measures it again, refreshing once when the answer changes. The
/// element's own width must not depend on the answer, or it could oscillate.
pub fn narrower_than(
    id: ElementId,
    limit: Rems,
    window: &mut Window,
    cx: &mut App,
) -> (bool, impl IntoElement + use<>) {
    let narrow = Rc::clone(
        window
            .use_keyed_state(id, cx, |_, _| Rc::new(Cell::new(false)))
            .read(cx),
    );
    let was = narrow.get();
    let watch = canvas(
        move |bounds, window, _| {
            let now = bounds.size.width < resolve(limit, window);
            if narrow.replace(now) != now {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    (was, watch)
}

/// A labelled form row; see [`form_row`].
#[derive(IntoElement)]
pub struct FormRow {
    id: ElementId,
    label: SharedString,
    label_width: Option<Rems>,
    hint: Option<(ElementId, SharedString)>,
    control: AnyElement,
}

/// One form row: a muted, left-aligned label in a `FORM_LABEL_WIDTH` column that wraps long
/// text, then `control`. Narrower than `FORM_STACK_WIDTH`, the label sits above the control.
/// Stacking measures the row, so its parent needs a definite width.
pub fn form_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> FormRow {
    FormRow {
        id: id.into(),
        label: label.into(),
        label_width: None,
        hint: None,
        control: control.into_any_element(),
    }
}

impl FormRow {
    /// An id for a wrapper around this row, distinct from the row's own.
    pub fn wrapper_id(&self) -> ElementId {
        (self.id.clone(), "wrapper").into()
    }

    /// Sets the label column's width in place of `FORM_LABEL_WIDTH`; such a row never stacks.
    pub fn label_width(mut self, width: Rems) -> Self {
        self.label_width = Some(width);
        self
    }

    /// Muted `TEXT_SMALL` text with id `id` under the control, in the control column.
    pub fn hint(mut self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        self.hint = Some((id.into(), text.into()));
        self
    }
}

impl RenderOnce for FormRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // A custom label width never stacks.
        let stacks = self.label_width.is_none();
        let (narrow, watch) = narrow_watch(self.id.clone(), window, cx);
        let stacked = stacks && narrow;
        let watch = stacks.then_some(watch);
        // Stacked, an empty label would only leave a blank band; side by side it holds the column.
        let show_label = !(stacked && self.label.is_empty());
        // Side by side, the label's padded line band is exactly `INPUT_HEIGHT`, so one line
        // centres on the control's first line and a wrapped label starts there.
        let label = div()
            .id("form-label")
            .aria_label(self.label.clone())
            .test_support()
            .text_color(cx.theme().muted_foreground)
            .line_height(relative(FORM_LABEL_LINE_HEIGHT))
            .whitespace_normal()
            .map(|label| {
                if stacked {
                    label.w_full()
                } else {
                    label
                        .w(self.label_width.unwrap_or(FORM_LABEL_WIDTH))
                        .flex_none()
                        .min_h(INPUT_HEIGHT)
                        .py(SPACE_1)
                }
            })
            .child(self.label);
        let control = v_flex()
            .id("form-control")
            .test_support()
            .min_w_0()
            .map(|c| if stacked { c.w_full() } else { c.flex_1() })
            .child(
                h_flex()
                    .w_full()
                    .min_h(INPUT_HEIGHT)
                    .items_center()
                    .child(self.control),
            )
            .children(self.hint.map(|(id, text)| {
                div()
                    .id(id)
                    .test_support()
                    .aria_label(text.clone())
                    .text_size(TEXT_SMALL)
                    .text_color(cx.theme().muted_foreground)
                    .child(text)
            }));
        let row = if stacked {
            v_flex().gap(SPACE_1)
        } else {
            h_flex().items_start().gap(SPACE_2)
        };
        row.id(self.id)
            .test_support()
            .relative()
            .w_full()
            .text_size(TEXT_UI)
            .when(show_label, |row| row.child(label))
            .child(control)
            .children(watch)
    }
}

/// A Preferences row; see [`setting_row`].
#[derive(IntoElement)]
pub struct SettingRow {
    id: ElementId,
    label: SharedString,
    help: Option<(ElementId, SharedString)>,
    control: AnyElement,
}

/// A settings row: the label with its help under it in a `PREFS_LABEL_WIDTH` column, then the
/// control. Stacks in a parent narrower than `PREFS_STACK_WIDTH`, which needs a definite width.
pub fn setting_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    help: Option<(ElementId, SharedString)>,
    control: impl IntoElement,
) -> SettingRow {
    SettingRow {
        id: id.into(),
        label: label.into(),
        help,
        control: control.into_any_element(),
    }
}

impl RenderOnce for SettingRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (stacked, watch) = narrower_than(self.id.clone(), PREFS_STACK_WIDTH, window, cx);
        let theme = cx.theme();
        let (foreground, muted) = (theme.foreground, theme.muted_foreground);
        // Side by side, one label line is as tall as an input and centres on the control, as in
        // a form row.
        let label = div()
            .id("form-label")
            .aria_label(self.label.clone())
            .test_support()
            .w_full()
            .text_color(foreground)
            .line_height(relative(FORM_LABEL_LINE_HEIGHT))
            .whitespace_normal()
            .when(!stacked, |label| label.min_h(INPUT_HEIGHT).py(SPACE_1))
            .child(self.label);
        let help = self.help.map(|(id, text)| {
            div()
                .id(id)
                .test_support()
                .aria_label(text.clone())
                .w_full()
                .whitespace_normal()
                .text_size(TEXT_SMALL)
                .text_color(muted)
                .child(text)
        });
        let texts = v_flex()
            .map(|texts| {
                if stacked {
                    texts.w_full()
                } else {
                    texts.w(PREFS_LABEL_WIDTH).flex_none()
                }
            })
            .child(label)
            .children(help);
        let control = v_flex()
            .id("form-control")
            .test_support()
            .min_w_0()
            .map(|c| if stacked { c.w_full() } else { c.flex_1() })
            .child(
                h_flex()
                    .w_full()
                    .min_h(INPUT_HEIGHT)
                    .items_center()
                    .child(self.control),
            );
        let row = if stacked {
            v_flex().gap(SPACE_1)
        } else {
            h_flex().items_start().gap(SPACE_2)
        };
        row.id(self.id)
            .test_support()
            .relative()
            .w_full()
            .text_size(TEXT_UI)
            .child(texts)
            .child(control)
            .child(watch)
    }
}

/// A line as wide as its parent that parts two rows; see [`hairline`].
#[derive(IntoElement)]
pub struct Hairline {
    id: ElementId,
}

/// A one-pixel line in the theme's border colour, at any zoom.
pub fn hairline(id: impl Into<ElementId>) -> Hairline {
    Hairline { id: id.into() }
}

impl RenderOnce for Hairline {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .test_support()
            .flex_none()
            .w_full()
            .border_t_1()
            .border_color(cx.theme().border)
    }
}

/// A control lined up with those of the form rows above it; see [`form_under`].
#[derive(IntoElement)]
pub struct FormUnder {
    id: ElementId,
    control: AnyElement,
}

/// `control` on a line of its own, starting where a [`form_note`]'s text does.
pub fn form_under(id: impl Into<ElementId>, control: impl IntoElement) -> FormUnder {
    FormUnder {
        id: id.into(),
        control: control.into_any_element(),
    }
}

impl RenderOnce for FormUnder {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (narrow, watch) = narrow_watch(self.id.clone(), window, cx);
        h_flex()
            .id(self.id)
            .relative()
            .w_full()
            .when(!narrow, |el| el.pl(FORM_LABEL_WIDTH + SPACE_2))
            .child(self.control)
            .child(watch)
    }
}

/// A form section heading; see [`form_heading`].
#[derive(IntoElement)]
pub struct FormHeading {
    id: ElementId,
    title: SharedString,
}

/// A section heading: `TEXT_UI`, semibold, theme foreground.
pub fn form_heading(id: impl Into<ElementId>, title: impl Into<SharedString>) -> FormHeading {
    FormHeading {
        id: id.into(),
        title: title.into(),
    }
}

impl RenderOnce for FormHeading {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .test_support()
            .text_size(TEXT_UI)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().foreground)
            .child(self.title)
    }
}

/// A field with its `unit` ("ms", "s", "MB") in muted text right beside it; the unit is
/// found by `id` and reads as its label.
pub fn with_unit(
    field: impl IntoElement,
    id: impl Into<ElementId>,
    unit: &'static str,
    cx: &App,
) -> Div {
    h_flex().items_center().gap(SPACE_1).child(field).child(
        div()
            .id(id)
            .test_support()
            .aria_label(unit)
            .flex_none()
            .text_color(cx.theme().muted_foreground)
            .child(unit),
    )
}

/// Muted helper text under a form; see [`form_note`].
#[derive(IntoElement)]
pub struct FormNote {
    id: ElementId,
    text: SharedString,
    danger: bool,
    // The label column the text starts after, and the parent width below which it does not.
    // `None` starts it at the rows' left edge.
    column: Option<(Rems, Rems)>,
}

/// Muted helper text whose left edge lines up with the control column, or with the stacked
/// rows when its parent is narrower than `FORM_STACK_WIDTH`. Its parent needs a definite width.
pub fn form_note(id: impl Into<ElementId>, text: impl Into<SharedString>) -> FormNote {
    FormNote {
        id: id.into(),
        text: text.into(),
        danger: false,
        column: Some((FORM_LABEL_WIDTH, FORM_STACK_WIDTH)),
    }
}

impl FormNote {
    /// Danger-coloured text, for a field error under the rows.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Starts the note at the rows' left edge instead of the control column.
    pub fn flush(mut self) -> Self {
        self.column = None;
        self
    }

    /// Lines the note up with the controls of [`setting_row`]s instead of [`form_row`]s.
    pub fn in_settings(mut self) -> Self {
        self.column = Some((PREFS_LABEL_WIDTH, PREFS_STACK_WIDTH));
        self
    }
}

impl RenderOnce for FormNote {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (indent, watch) = match self.column {
            Some((label, limit)) => {
                let (narrow, watch) = narrower_than(self.id.clone(), limit, window, cx);
                ((!narrow).then_some(label), Some(watch))
            }
            None => (None, None),
        };
        let theme = cx.theme();
        let color = if self.danger {
            theme.danger
        } else {
            theme.muted_foreground
        };
        // The wrapper spans the parent so the watch measures the same width a row does; the
        // indent is its padding, which leaves the text element itself starting at the column.
        div()
            .relative()
            .w_full()
            .when_some(indent, |n, label| n.pl(label + SPACE_2))
            .child(
                div()
                    .id(self.id)
                    .test_support()
                    .aria_label(self.text.clone())
                    .text_size(TEXT_SMALL)
                    .text_color(color)
                    .child(self.text),
            )
            .children(watch)
    }
}

/// A small rounded count with tabular figures, or `None` for zero so callers can skip it.
pub fn count_badge(n: usize) -> Option<AnyElement> {
    badge(n, Tag::secondary())
}

/// An unpainted, zero-width count badge: it gives a row a counted tab's height at any zoom.
pub fn badge_strut() -> AnyElement {
    div()
        .w_0()
        .overflow_hidden()
        .invisible()
        .children(count_badge(1))
        .into_any_element()
}

/// `count_badge` in the danger colour, for a count of failures.
pub fn danger_count_badge(n: usize) -> Option<AnyElement> {
    badge(n, Tag::danger())
}

/// `count_badge` in the warning colour, for a count where a check was skipped.
pub fn warning_count_badge(n: usize) -> Option<AnyElement> {
    badge(n, Tag::warning())
}

/// A warning-coloured badge carrying `text` instead of a number, for a pass beside skips.
pub fn warning_text_badge(text: String) -> AnyElement {
    text_badge(text, Tag::warning())
}

/// A danger-coloured badge carrying `text` instead of a number, for a count of failures.
pub fn danger_text_badge(text: String) -> AnyElement {
    text_badge(text, Tag::danger())
}

fn text_badge(text: String, tag: Tag) -> AnyElement {
    let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));
    tag.small()
        .rounded_full()
        .font_features(tnum)
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}

/// `count_badge` in the success colour, for a count where every check passed.
pub fn success_count_badge(n: usize) -> Option<AnyElement> {
    badge(n, Tag::success())
}

/// A semantic colour: muted, success (all passed), warning (passed but not fully verified) or
/// danger (something failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Neither all passed nor anything failed.
    Muted,
    /// Every check passed.
    Success,
    /// Passed, but a check was skipped or never verified.
    Warning,
    /// Something failed or errored.
    Danger,
}

impl Tone {
    /// The tone's colour in the current theme.
    pub fn colour(self, cx: &App) -> Hsla {
        let t = cx.theme();
        match self {
            Tone::Muted => t.muted_foreground,
            Tone::Success => t.success,
            Tone::Warning => t.warning,
            Tone::Danger => t.danger,
        }
    }
}

fn badge(n: usize, tag: Tag) -> Option<AnyElement> {
    if n == 0 {
        return None;
    }
    let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));
    Some(
        tag.small()
            .rounded_full()
            .font_features(tnum)
            .child(n.to_string())
            .into_any_element(),
    )
}

/// The key bound to `action`, as a hint. A context-bound key is found along the focused
/// element's path, then in `context` and the Shell's, so hints hold while focus sits outside
/// them; the context-free lookup still covers globally bound actions.
pub fn key_hint(
    action: &dyn Action,
    context: Option<&'static str>,
    window: &Window,
    cx: &App,
) -> Option<Kbd> {
    window
        .focused(cx)
        .and_then(|focus| Kbd::binding_for_action_in(action, &focus, window))
        .or_else(|| context.and_then(|ctx| Kbd::binding_for_action(action, Some(ctx), window)))
        .or_else(|| Kbd::binding_for_action(action, Some(SHELL_CONTEXT), window))
        .or_else(|| Kbd::binding_for_action(action, None, window))
}

/// A centred title with one button per action, each followed by its key hint when bound.
#[derive(IntoElement)]
pub struct EmptyState {
    id: ElementId,
    title: SharedString,
    actions: Vec<(SharedString, Box<dyn Action>)>,
    key_context: Option<&'static str>,
    note: Option<(usize, ElementId, SharedString)>,
}

impl EmptyState {
    /// Also looks key hints up in `context`, for actions bound only inside a view that may
    /// not hold focus.
    pub fn key_context(mut self, context: &'static str) -> EmptyState {
        self.key_context = Some(context);
        self
    }

    /// A muted line `id` under action `ix` that qualifies that action alone.
    pub fn note(
        mut self,
        ix: usize,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
    ) -> EmptyState {
        self.note = Some((ix, id.into(), text.into()));
        self
    }
}

/// An empty state scoped by `id`, offering `actions` as labelled buttons.
pub fn empty_state(
    id: impl Into<ElementId>,
    title: &str,
    actions: &[(&str, &dyn Action)],
) -> EmptyState {
    EmptyState {
        id: id.into(),
        title: title.to_string().into(),
        actions: actions
            .iter()
            .map(|(label, action)| (label.to_string().into(), action.boxed_clone()))
            .collect(),
        key_context: None,
        note: None,
    }
}

impl RenderOnce for EmptyState {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let context = self.key_context;
        let muted = cx.theme().muted_foreground;
        let mut note = self.note;
        let rows = self
            .actions
            .into_iter()
            .enumerate()
            .map(|(ix, (label, action))| {
                let hint = key_hint(action.as_ref(), context, window, cx);
                // The hint hangs off the button's right edge, out of the row's layout, so a
                // hint that appears when focus arrives on press never moves the button.
                h_flex()
                    .relative()
                    .child(
                        Button::new(("empty-action", ix))
                            .solid_ring(cx)
                            .ghost()
                            .label(label)
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(action.boxed_clone(), cx)
                            }),
                    )
                    .children(hint.map(|kbd| {
                        h_flex()
                            .id(("empty-kbd", ix))
                            .test_support()
                            .absolute()
                            .top_0()
                            .h_full()
                            .left(relative(1.))
                            .ml(SPACE_2)
                            .child(kbd)
                    }))
                    .into_any_element()
            })
            .enumerate()
            .map(|(ix, row)| match note.take_if(|(at, ..)| *at == ix) {
                Some((_, id, text)) => v_flex()
                    .items_center()
                    .child(row)
                    .child(
                        div()
                            .id(id)
                            .test_support()
                            .aria_label(text.clone())
                            .text_size(TEXT_SMALL)
                            .text_color(muted)
                            .child(text),
                    )
                    .into_any_element(),
                None => row,
            });
        v_flex()
            .id(self.id)
            .test_support()
            .size_full()
            .items_center()
            .justify_center()
            .gap(SPACE_3)
            .p(SPACE_5)
            .child(
                div()
                    .id("empty-title")
                    .test_support()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.title),
            )
            .child(v_flex().items_center().gap(SPACE_1).children(rows))
    }
}

/// Whether `text`, trimmed, is exactly one `{{name}}` reference; the name may be dotted.
pub fn is_variable_reference(text: &str) -> bool {
    let Some(name) = text
        .trim()
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
    else {
        return false;
    };
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c == '{' || c == '}')
}

/// Masks a secret input unless its whole text, trimmed, is exactly one `{{var}}` reference,
/// which shows so the user sees what it names; anything else stays hidden.
pub fn mask_unless_template(
    input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    let state = input.read(cx);
    let masked = !is_variable_reference(&state.value());
    if state.presentation().is_masked() != masked {
        input.update(cx, |s, cx| s.set_masked(masked, window, cx));
    }
}

/// Masks secret inputs by their text, as [`mask_unless_template`] does, but only when an
/// input's text turns into or out of one `{{var}}` reference, so a reveal by the input's eye
/// button holds while the user types. Each input it has masked is kept, with whether its
/// text was a reference when last seen, or `None` once that is forgotten.
#[derive(Default)]
pub struct SecretMasks(HashMap<gpui_kit::EntityId, Option<bool>>);

impl SecretMasks {
    /// Masks `input` unless its text is one reference, when that has changed since last seen.
    pub fn apply(&mut self, input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
        let reference = is_variable_reference(&input.read(cx).value());
        if self.0.insert(input.entity_id(), Some(reference)) == Some(Some(reference)) {
            return;
        }
        if input.read(cx).presentation().is_masked() == reference {
            input.update(cx, |s, cx| s.set_masked(!reference, window, cx));
        }
    }

    /// Puts `text` in `input` for a value the user did not type. A changed text is masked by
    /// the next [`SecretMasks::apply`], and a secret one is masked before the text lands, so
    /// a reveal never shows it and nothing marks it.
    pub fn fill(
        &mut self,
        input: &Entity<InputState>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if input.read(cx).value() != text
            && let Some(seen) = self.0.get_mut(&input.entity_id())
        {
            *seen = None;
            if !input.read(cx).presentation().is_masked() {
                input.update(cx, |s, cx| s.set_masked(true, window, cx));
            }
        }
        sync_input_text(input, text, window, cx);
    }

    /// Forgets every reveal, so the next [`SecretMasks::apply`] masks each input by its text.
    pub fn forget(&mut self) {
        self.0.values_mut().for_each(|seen| *seen = None);
    }
}

/// What a secret field shows while its value is in `.env`, or held for it until the save:
/// a note and a Replace button in place of the input, so the reference text is never shown
/// or edited by accident. The tooltip says where the value lives.
pub fn stored_secret(
    id: impl Into<ElementId>,
    replace_id: impl Into<ElementId>,
    home: crate::snapshot::SecretHome,
    on_replace: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    use crate::secret_storage::SecretStorage;
    use crate::snapshot::SecretHome;
    let (text, tip) = match home {
        SecretHome::Held => (
            SecretStorage::DotenvHeld.text(),
            "When you save, the value goes into this collection's .env file, which is kept \
             out of git.",
        ),
        SecretHome::Stored => (
            SecretStorage::Dotenv.text(),
            "The value lives in this collection's .env file, which is kept out of git.",
        ),
    };
    h_flex()
        .id(id)
        .test_support()
        .gap(SPACE_2)
        .items_center()
        .min_w_0()
        .aria_label(text)
        .tooltip(self::tooltip(move |window, cx| {
            Tooltip::new(tip).build(window, cx)
        }))
        // In a narrow slot the note wraps to a second small line and then cuts, so it never
        // pushes Replace past the slot; the tooltip and label keep the whole note.
        .child(
            div()
                .min_w_0()
                .text_size(TEXT_SMALL)
                .line_height(relative(1.15))
                .line_clamp(2)
                .text_ellipsis()
                .text_color(cx.theme().muted_foreground)
                .child(text),
        )
        .child(
            Button::new(replace_id)
                .solid_ring(cx)
                .label("Replace")
                .small()
                .flex_none()
                .on_click(on_replace),
        )
}

/// A zero-size marker for inside a kit tab. The kit's tab list owns each tab's keyboard focus;
/// the marker sits under that tab and is never a tab stop, so [`focused_tab`] can tell which
/// tab holds focus. Having no area, it never takes a click's focus from the tab.
pub fn tab_focus_marker(handle: &FocusHandle) -> impl IntoElement + use<> {
    div().absolute().size_0().track_focus(handle)
}

/// A fresh handle for a [`tab_focus_marker`].
pub fn tab_marker_handle(cx: &mut App) -> FocusHandle {
    cx.focus_handle().tab_stop(false)
}

/// The position of the tab whose marker alone sits under keyboard focus, as last drawn. Focus
/// on an ancestor of the whole strip is over every marker, so no tab counts as focused then.
pub fn focused_tab<'a>(
    markers: impl IntoIterator<Item = &'a FocusHandle>,
    window: &Window,
    cx: &App,
) -> Option<usize> {
    let focused = window.focused(cx)?;
    let mut under = markers
        .into_iter()
        .enumerate()
        .filter(|(_, m)| focused.contains(m, window))
        .map(|(ix, _)| ix);
    let first = under.next()?;
    under.next().is_none().then_some(first)
}

/// `view` drawn from its last frame until it is notified, unless assistive technology is
/// connected, so a key typed elsewhere in the window does not lay it out and paint it again;
/// it fills its parent.
pub(crate) fn cached<V: Render>(view: &Entity<V>, window: &Window) -> AnyElement {
    let full = gpui_kit::StyleRefinement::default().size_full();
    // A view reused from its last frame leaves its nodes out of the accessibility tree, so
    // while assistive technology is connected it is drawn afresh every frame.
    if window.is_a11y_active() {
        let mut wrapper = div();
        *wrapper.style() = full;
        return wrapper.child(view.clone()).into_any_element();
    }
    view.clone().cached(full).into_any_element()
}

/// Shows or hides `editor`'s line numbers as Preferences says, now and after every settings
/// change while the returned subscription lives. `None` without an `AppState`, where they show.
pub fn follow_line_numbers<V: 'static>(
    editor: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<gpui_kit::Subscription> {
    let show = crate::settings::line_numbers(cx);
    editor.update(cx, |e, cx| e.set_line_number(show, window, cx));
    let settings = cx.try_global::<AppState>()?.settings.clone();
    let editor = editor.downgrade();
    Some(cx.observe_in(&settings, window, move |_, _, window, cx| {
        let show = crate::settings::line_numbers(cx);
        let _ = editor.update(cx, |e, cx| e.set_line_number(show, window, cx));
    }))
}

/// Redraws the calling view on every settings change. A view drawn `cached` needs it:
/// theme writes refresh every window, but a setting the theme does not carry refreshes
/// nothing. `None` without an `AppState`.
pub(crate) fn redraw_on_settings<V: 'static>(
    cx: &mut gpui_kit::Context<V>,
) -> Option<gpui_kit::Subscription> {
    let settings = cx.try_global::<AppState>()?.settings.clone();
    Some(cx.observe(&settings, |_, _, cx| cx.notify()))
}

/// Runs `f`, then redraws the view, when the density changed; other settings do nothing.
/// `None` without an `AppState`.
pub(crate) fn on_density<V: 'static>(
    cx: &mut gpui_kit::Context<V>,
    f: impl Fn(&mut V, &mut gpui_kit::Context<V>) + 'static,
) -> Option<gpui_kit::Subscription> {
    let settings = cx.try_global::<AppState>()?.settings.clone();
    let seen = Cell::new(settings::density(cx));
    Some(cx.observe(&settings, move |view, _, cx| {
        let now = settings::density(cx);
        if seen.replace(now) != now {
            f(view, cx);
            cx.notify();
        }
    }))
}

/// Measures the rows of `rows` again, keeping its place, when the density changed: a list keeps
/// the heights it measured, which would throw off its next scroll.
pub(crate) fn remeasure_on_density<V: 'static>(
    rows: &ListState,
    cx: &mut gpui_kit::Context<V>,
) -> Option<gpui_kit::Subscription> {
    let rows = rows.clone();
    on_density(cx, move |_, _| rows.remeasure())
}

/// A select row valued by `V` (its label unless given one), whose drawn row registers as
/// `{select}-option-{key}`.
///
/// The kit draws select rows without `.test_support()`, so the row content registers itself;
/// a click on it bubbles to the kit row's confirm handler.
#[derive(Debug, Clone)]
pub struct IdItem<V = SharedString> {
    id: SharedString,
    title_id: SharedString,
    label: SharedString,
    value: V,
    tint: Option<StatusClass>,
}

/// A kit select over [`IdItem`] rows.
pub type IdSelect = gpui_kit::component::select::SelectState<Vec<IdItem>>;

impl IdItem {
    /// A row of the select `select` showing `label`, found by the stable `key`.
    pub fn new(select: &str, key: &str, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        IdItem::valued(select, key, label.clone(), label)
    }
}

impl<V> IdItem<V> {
    /// A row showing `label` whose pick yields `value`, so rows with the same text stay apart.
    pub fn valued(select: &str, key: &str, label: impl Into<SharedString>, value: V) -> Self {
        IdItem {
            id: format!("{select}-option-{key}").into(),
            title_id: format!("{select}-title").into(),
            label: label.into(),
            value,
            tint: None,
        }
    }

    /// Draws the row's label in `class`'s colour.
    pub fn tinted(mut self, class: StatusClass) -> Self {
        self.tint = Some(class);
        self
    }

    /// The label's colour, when the row is tinted.
    pub fn color(&self, cx: &App) -> Option<Hsla> {
        self.tint.map(|class| class.color(cx))
    }
}

/// Rows of `select`, one per label, each keyed by its label as shown so distinct labels
/// never share an id.
pub fn id_items<L: Into<SharedString>>(
    select: &str,
    labels: impl IntoIterator<Item = L>,
) -> Vec<IdItem> {
    labels
        .into_iter()
        .map(|l| {
            let label = l.into();
            IdItem::new(select, &label, label.clone())
        })
        .collect()
}

impl<V: Clone + PartialEq> gpui_kit::component::select::SelectItem for IdItem<V> {
    type Value = V;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &V {
        &self.value
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id.clone())
            .test_support()
            .when_some(self.color(cx), |d, color| d.text_color(color))
            .child(self.label.clone())
    }

    // A tinted row keeps its tint once chosen, so the closed select reads as its open rows do.
    fn display_title(&self) -> Option<AnyElement> {
        let class = self.tint?;
        Some(
            TintedTitle {
                id: self.title_id.clone(),
                label: self.label.clone(),
                class,
            }
            .into_any_element(),
        )
    }
}

// A closed select's title in its row's tint, found by `{select}-title`.
#[derive(IntoElement)]
struct TintedTitle {
    id: SharedString,
    label: SharedString,
    class: StatusClass,
}

impl RenderOnce for TintedTitle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .test_support()
            .text_color(self.class.color(cx))
            .child(self.label)
    }
}
