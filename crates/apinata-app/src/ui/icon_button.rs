//! The button for a control that shows only an icon. It is the kit's button, and beside it the
//! name shows while the keyboard's focus is on it, as the mouse tooltip does under the pointer.

use std::sync::Arc;

use gpui_kit::base::{POPUP_PRIORITY, Placement, TooltipPositioner, layer_priority};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Icon, Selectable, Sizable, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, AvailableSpace, Bounds, ClickEvent, Element, ElementId, FocusHandle,
    Global, GlobalElementId, Hsla, InspectorElementId, InteractiveElement, Interactivity,
    IntoElement, LayoutId, ParentElement, Pixels, Point, RenderOnce, SharedString, StyleRefinement,
    Styled, TestSupportExt as _, WeakEntity, Window, div,
};

use super::{ChooseButton, KeyTip, KeyTooltip, LockButton, SolidRing};
use crate::focus_mode;

// Adds the tooltip's shortcut to the popup's card.
type Dress = Box<dyn FnOnce(Tooltip) -> Tooltip>;

/// The kit's button for a control without words on screen. While the keyboard's focus is on it,
/// a popup beside it shows its tooltip, or its accessibility label when it has no tooltip.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    button: Button,
    focus: Option<FocusHandle>,
    name: Option<SharedString>,
    tip: Option<SharedString>,
    shortcut: Option<Dress>,
    placement: Option<Placement>,
    worded: bool,
}

impl IconButton {
    /// A button with nothing in it yet, under `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            button: Button::new(id.clone()),
            id,
            focus: None,
            name: None,
            tip: None,
            shortcut: None,
            placement: None,
            worded: false,
        }
    }

    // Changes the kit's button and nothing else.
    fn with(mut self, change: impl FnOnce(Button) -> Button) -> Self {
        self.button = change(self.button);
        self
    }

    /// The icon it shows.
    #[expect(
        clippy::disallowed_methods,
        reason = "this is the button the rule points to"
    )]
    pub fn icon(self, icon: impl Into<Icon>) -> Self {
        let icon: Icon = icon.into();
        self.with(|b| b.icon(icon))
    }

    /// Words on the button itself, so it needs no popup.
    pub fn label(self, label: impl Into<SharedString>) -> Self {
        self.with(|b| b.label(label)).worded(true)
    }

    /// Whether the button's own content spells its name, which leaves the popup out.
    pub fn worded(mut self, worded: bool) -> Self {
        self.worded = worded;
        self
    }

    /// The name a screen reader announces, and the popup's words without a tooltip.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.name = Some(label.clone());
        self.with(|b| b.accessibility_label(label))
    }

    /// The words of both the mouse tooltip and the popup.
    pub fn tooltip(self, words: impl Into<SharedString>) -> Self {
        let words = words.into();
        self.with(|b| b.tooltip(words.clone())).named(words)
    }

    /// As [`IconButton::tooltip`], followed by the key bound to `action` in `context`.
    pub fn tooltip_with_action(
        self,
        words: impl Into<SharedString>,
        action: &dyn Action,
        context: Option<&'static str>,
    ) -> Self {
        let (words, owned) = (words.into(), action.boxed_clone());
        let mut this = self
            .with(|b| b.tooltip_with_action(words.clone(), action, context))
            .named(words);
        this.shortcut = Some(Box::new(move |card| card.action(owned.as_ref(), context)));
        this
    }

    /// The popup's words alone, for a button whose mouse tooltip sits on an element around it.
    pub fn named(mut self, words: impl Into<SharedString>) -> Self {
        self.tip = Some(words.into());
        self.shortcut = None;
        self
    }

    /// The side the mouse tooltip and the popup open on, where there is room.
    pub fn tooltip_placement(mut self, placement: Placement) -> Self {
        self.placement = Some(placement);
        self.with(|b| b.tooltip_placement(placement))
    }

    /// Runs `handler` on a click, or on Enter or Space while it has the focus.
    pub fn on_click(self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.with(|b| b.on_click(handler))
    }

    /// Uses the caller's focus handle in place of the button's own.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// Whether Tab stops on it.
    pub fn tab_stop(self, stop: bool) -> Self {
        self.with(|b| b.tab_stop(stop))
    }

    /// Its place in the Tab order.
    pub fn tab_index(self, index: isize) -> Self {
        self.with(|b| b.tab_index(index))
    }

    /// Less padding around what it shows.
    pub fn compact(self) -> Self {
        self.with(Button::compact)
    }

    // The popup this button would show, or `None` when it has words of its own or no name.
    fn card(&mut self) -> Option<Card> {
        let words = self.tip.clone().or_else(|| self.name.clone())?;
        (!self.worded).then(|| Card {
            words,
            placement: self.placement,
            shortcut: self.shortcut.take(),
        })
    }
}

impl Styled for IconButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.button.style()
    }
}

impl InteractiveElement for IconButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.button.interactivity()
    }
}

impl ParentElement for IconButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.button.extend(elements);
    }
}

impl Sizable for IconButton {
    fn with_size(self, size: impl Into<Size>) -> Self {
        self.with(|b| b.with_size(size))
    }
}

impl Disableable for IconButton {
    fn disabled(self, disabled: bool) -> Self {
        self.with(|b| b.disabled(disabled))
    }
}

impl Selectable for IconButton {
    fn selected(self, selected: bool) -> Self {
        self.with(|b| b.selected(selected))
    }

    fn is_selected(&self) -> bool {
        self.button.is_selected()
    }

    fn open(self, open: bool) -> Self {
        self.with(|b| b.open(open))
    }

    fn is_open(&self) -> bool {
        self.button.is_open()
    }
}

impl ButtonVariants for IconButton {
    fn with_variant(self, variant: ButtonVariant) -> Self {
        self.with(|b| b.with_variant(variant))
    }
}

impl DropdownMenu for IconButton {}

impl ChooseButton for IconButton {
    fn chosen(self, selected: bool, look: (Hsla, Hsla)) -> Self {
        self.with(|b| b.chosen(selected, look))
    }

    fn toggle(self, on: bool, cx: &App) -> Self {
        self.with(|b| b.toggle(on, cx))
    }

    fn view_shown(self, shown: bool, cx: &App) -> Self {
        self.with(|b| b.view_shown(shown, cx))
    }
}

impl LockButton for IconButton {
    fn lock(self, disabled: bool, cx: &App) -> Self {
        self.with(|b| b.lock(disabled, cx))
    }

    fn lock_filled(self, disabled: bool, cx: &App) -> Self {
        self.with(|b| b.lock_filled(disabled, cx))
    }
}

impl SolidRing for IconButton {
    fn solid_ring(self, cx: &App) -> Self {
        self.with(|b| b.solid_ring(cx))
    }
}

impl KeyTooltip for IconButton {
    fn key_tooltip(self, tip: KeyTip) -> Self {
        let (words, key) = (tip.label.clone(), tip.key.clone());
        let mut this = self.with(|b| b.key_tooltip(tip)).named(words);
        this.shortcut = Some(Box::new(move |card| card.key_binding(key.map(Kbd::new))));
        this
    }
}

/// The element id of the words in the popup of the button `id`: `x` gives `x-focus-tip`,
/// `("x", 3)` gives `("x-focus-tip", 3)`, and any other id a child of it named `focus-tip`.
pub fn tip_id(id: &ElementId) -> ElementId {
    match id {
        ElementId::Name(name) => ElementId::Name(format!("{name}-focus-tip").into()),
        ElementId::NamedInteger(name, ix) => {
            ElementId::NamedInteger(format!("{name}-focus-tip").into(), *ix)
        }
        other => ElementId::NamedChild(Arc::new(other.clone()), "focus-tip".into()),
    }
}

// What a button keeps between frames, for as long as it is drawn.
struct Tip {
    focus: FocusHandle,
    // Escape or the pointer hid the popup; it stays hidden until the focus leaves.
    quiet: bool,
}

// The button whose popup is on screen. Weak, so a button that is gone has none.
#[derive(Default)]
struct Shown(Option<WeakEntity<Tip>>);

impl Global for Shown {}

/// Hides the popup the keyboard brought up in `window` and says whether one showed; without one
/// nothing is redrawn. It comes back once the focus has left its button and returned.
pub fn hush_tip(window: &mut Window, cx: &mut App) -> bool {
    let shown = cx
        .try_global::<Shown>()
        .and_then(|s| s.0.as_ref()?.upgrade());
    let Some(tip) = shown.filter(|tip| {
        let tip = tip.read(cx);
        !tip.quiet && tip.focus.is_focused(window) && wanted(window, cx)
    }) else {
        return false;
    };
    tip.update(cx, |tip, _| tip.quiet = true);
    window.refresh();
    true
}

// Popups go with the focus ring, in the window the keys reach.
fn wanted(window: &Window, cx: &App) -> bool {
    focus_mode::is_keyboard(cx) && window.is_window_active()
}

impl RenderOnce for IconButton {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Under the id the kit's own handle would have, so a button keeps its focus either way.
        let focus = self.focus.take().unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let card = self.card();
        let button = self.button.track_focus(&focus);
        named(self.id, button, &focus, card, window, cx)
    }
}

/// `control`, with id `id` and `focus` as its focus handle, showing `card` beside it while the
/// keyboard's focus is on it.
pub(super) fn named(
    id: ElementId,
    control: impl InteractiveElement + IntoElement,
    focus: &FocusHandle,
    card: Option<Card>,
    window: &mut Window,
    cx: &mut App,
) -> Named {
    let tip = window.use_keyed_state(id.clone(), cx, |_, _| Tip {
        focus: focus.clone(),
        quiet: false,
    });
    let focused = focus.is_focused(window);
    tip.update(cx, |tip, _| {
        tip.quiet &= focused;
        tip.focus = focus.clone();
    });
    let button = control
        // The button under the pointer is about to show the pointer's own popup.
        .on_mouse_move(|_, window, cx| {
            hush_tip(window, cx);
        })
        .into_any_element();
    Named {
        id,
        button,
        card,
        tip,
    }
}

/// What a popup shows, and on which side.
pub(super) struct Card {
    words: SharedString,
    placement: Option<Placement>,
    shortcut: Option<Dress>,
}

impl Card {
    /// A popup of `words` alone, on the side with room.
    pub(super) fn new(words: SharedString) -> Self {
        Self {
            words,
            placement: None,
            shortcut: None,
        }
    }
}

/// The button as it lays itself out, with its popup drawn from where this frame puts it.
pub(super) struct Named {
    id: ElementId,
    button: AnyElement,
    card: Option<Card>,
    tip: gpui_kit::Entity<Tip>,
}

impl Named {
    // Laid out on its own and deferred, so no scroll area cuts it off and the button, which the
    // kit sizes by its children, never changes with it.
    fn draw_card(&self, card: Card, at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Card {
            words,
            placement,
            shortcut,
        } = card;
        // Made here, so only the one button that shows its name formats an id.
        let id = tip_id(&self.id);
        let view =
            Tooltip::element(move |_, _| div().id(id.clone()).test_support().child(words.clone()))
                .when_some(shortcut, |card, dress| dress(card))
                .build(window, cx);
        let mut popup = TooltipPositioner::new(at)
            .when_some(placement, |p, side| p.placement(side))
            .child(view)
            .into_any_element();
        popup.layout_as_root(AvailableSpace::min_size(), window, cx);
        // Counted from the layer being laid out, so inside a dialog it paints over the dialog.
        let priority = layer_priority(POPUP_PRIORITY);
        window.defer_draw(popup, Point::default(), priority, None);
    }
}

impl Element for Named {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.button.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.button.prepaint(window, cx);
        if !self.tip.read(cx).focus.is_focused(window) {
            return;
        }
        // A button scrolled out of its area keeps the focus but has nowhere to show a name.
        let in_view = !window.content_mask().bounds.intersect(&bounds).is_empty();
        let card = (self.card.take())
            .filter(|_| in_view && wanted(window, cx) && !self.tip.read(cx).quiet);
        // A window behind has a focused button too, so only this button's own record is cleared.
        let (own, shown) = (self.tip.downgrade(), &mut cx.default_global::<Shown>().0);
        if card.is_some() {
            *shown = Some(own);
        } else {
            shown.take_if(|shown| *shown == own);
        }
        if let Some(card) = card {
            self.draw_card(card, bounds, window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.button.paint(window, cx);
    }
}
