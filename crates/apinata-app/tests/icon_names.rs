//! A button that shows only an icon shows its name while the keyboard's focus is on it.

use crate::support;

use apinata_app::{focus_mode, ui};
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, Bounds, Context, ElementId, Entity, FocusHandle, Modifiers, Pixels,
    ScrollHandle, TestAppContext, TestSupportExt as _, VisualTestContext, Window, div, point, px,
};
use support::*;

/// Where the words of `id`'s popup stood in the last drawn frame. It draws no frame of its own,
/// so a popup the app asked no redraw for is missing.
pub fn popup(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Option<Bounds<Pixels>> {
    let id = ui::tip_id(&id.into());
    cx.update_window(win, |_, w, _| w.try_find(id).map(|tip| tip.bounds()))
        .unwrap()
}

/// Where `id` stood in the last drawn frame.
pub fn stood(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Bounds<Pixels> {
    let id = id.into();
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

/// A key as the platform sends it, then the frame that follows if the app asked for one.
pub fn step(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str) {
    platform_press(cx, win, key);
    next_frame(cx, win);
}

/// Presses Tab until `id` has the focus.
pub fn key_to(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    for _ in 0..200 {
        step(cx, win, "tab");
        if ring_on(cx, win, id.clone()) {
            return;
        }
    }
    panic!("Tab never reached {id:?}");
}

// Two icon buttons in an area that scrolls. The first can be taken away while this view still
// holds its focus handle.
struct Pair {
    first: FocusHandle,
    gone: bool,
    scroll: ScrollHandle,
}

impl Render for Pair {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let icon = |id: &'static str, name: &'static str| {
            ui::IconButton::new(id)
                .ghost()
                .small()
                .icon(IconName::Close)
                .accessibility_label(name)
                .tooltip(name)
        };
        div()
            .id("pair")
            .test_support()
            .size_full()
            .p(px(60.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .when(!self.gone, |d| {
                d.child(icon("first", "First").track_focus(&self.first))
            })
            .child(icon("second", "Second"))
            .child(
                div()
                    .id("worded")
                    .test_support()
                    .size(px(40.))
                    .tooltip(ui::text_tooltip("worded-tooltip", "Words")),
            )
            .child(div().h(px(3000.)))
            .child(focus_mode::pointer_watch())
    }
}

fn pair(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Pair>) {
    support::init(cx);
    one_more(cx)
}

// A window of its own with the pair in it, active and with the focus on the first button.
fn one_more(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Pair>) {
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| Pair {
                    first: cx.focus_handle(),
                    gone: false,
                    scroll: ScrollHandle::new(),
                })
            })
        })
        .opened(cx)
        .unwrap();
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    key_to(cx, win, "first");
    assert!(popup(cx, win, "first").is_some());
    (win, view)
}

fn point_at(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    let to = stood(cx, win, id).center();
    VisualTestContext::from_window(win, cx).simulate_mouse_move(to, None, Modifiers::default());
    next_frame(cx, win);
}

#[gpui_kit::test]
fn a_click_or_the_pointer_takes_the_name_away(cx: &mut TestAppContext) {
    let (win, _view) = pair(cx);
    point_at(cx, win, "second");
    assert_eq!(popup(cx, win, "first"), None, "over another icon");
    step(cx, win, "tab");
    step(cx, win, "shift-tab");
    assert!(popup(cx, win, "first").is_some(), "coming back shows it");
    point_at(cx, win, "worded");
    assert!(popup(cx, win, "first").is_some(), "no other popup yet");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    next_frame(cx, win);
    next_frame(cx, win);
    assert!(present(cx, win, "worded-tooltip"));
    assert_eq!(popup(cx, win, "first"), None, "the pointer's popup is up");
    step(cx, win, "tab");
    step(cx, win, "shift-tab");
    assert!(popup(cx, win, "first").is_some());
    platform_click(cx, win, "first");
    next_frame(cx, win);
    assert_eq!(popup(cx, win, "first"), None, "after a click");
}

#[gpui_kit::test]
fn a_button_out_of_view_shows_no_name(cx: &mut TestAppContext) {
    let (win, view) = pair(cx);
    let scroll = view.read_with(cx, |v, _| v.scroll.clone());
    for (y, shows) in [(-2000., false), (0., true)] {
        scroll.set_offset(point(px(0.), px(y)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        next_frame(cx, win);
        assert!(ring_on(cx, win, "first"), "the focus stays");
        assert_eq!(popup(cx, win, "first").is_some(), shows, "at {y}");
        let hushed = cx
            .update_window(win, |_, w, cx| ui::hush_tip(w, cx))
            .unwrap();
        assert_eq!(hushed, shows, "there is one to hide only while it shows");
    }
}

// The focus stays on the handle of a button that is gone, so the focus alone proves nothing.
#[gpui_kit::test]
fn a_button_that_goes_away_takes_its_name_along(cx: &mut TestAppContext) {
    let (win, view) = pair(cx);
    view.update(cx, |v, cx| {
        v.gone = true;
        cx.notify();
    });
    for _ in 0..3 {
        frame(cx, win);
    }
    assert_eq!(popup(cx, win, "first"), None);
    let hushed = cx
        .update_window(win, |_, w, cx| ui::hush_tip(w, cx))
        .unwrap();
    assert!(!hushed, "nothing is left to hide");
}

#[gpui_kit::test]
fn an_inactive_window_shows_no_name(cx: &mut TestAppContext) {
    let (win, _view) = pair(cx);
    VisualTestContext::from_window(win, cx).deactivate_window();
    next_frame(cx, win);
    assert_eq!(popup(cx, win, "first"), None);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    next_frame(cx, win);
    assert!(popup(cx, win, "first").is_some());
}

#[gpui_kit::test]
fn the_popup_leaves_the_button_its_size_and_place(cx: &mut TestAppContext) {
    let (win, _view) = pair(cx);
    let with = stood(cx, win, "first");
    let hushed = cx
        .update_window(win, |_, w, cx| ui::hush_tip(w, cx))
        .unwrap();
    assert!(hushed);
    next_frame(cx, win);
    assert_eq!(popup(cx, win, "first"), None);
    assert_eq!(stood(cx, win, "first"), with);
}

// Each window keeps a focused button of its own, and both draw while one of them is active.
#[gpui_kit::test]
fn a_window_behind_leaves_the_name_in_front_alone(cx: &mut TestAppContext) {
    let (front, _view) = pair(cx);
    let (behind, _other) = one_more(cx);
    cx.update_window(front, |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    frame(cx, front);
    assert!(popup(cx, front, "first").is_some());
    frame(cx, behind);
    assert_eq!(popup(cx, behind, "first"), None);
    let hushed = cx
        .update_window(front, |_, w, cx| ui::hush_tip(w, cx))
        .unwrap();
    assert!(hushed, "Escape still finds the name in front");
    next_frame(cx, front);
    assert_eq!(popup(cx, front, "first"), None);
}

// Bounds are the same above and under the dialog, so this reads the draw order: the topmost
// opaque fill behind the words has to be the popup's own card, not the dialog's panel.
#[gpui_kit::test]
fn a_name_in_a_dialog_is_painted_over_the_dialog(cx: &mut TestAppContext) {
    let (win, _view) = pair(cx);
    cx.update_window(win, |_, w, cx| {
        ui::open_dialog(w, cx, |d, _, _| {
            d.close_button(false).child(
                div().id("panel").test_support().p(px(80.)).child(
                    ui::IconButton::new("inside")
                        .ghost()
                        .small()
                        .icon(IconName::Close)
                        .tooltip("Inside"),
                ),
            )
        });
    })
    .unwrap();
    frame(cx, win);
    key_to(cx, win, "inside");
    let words = popup(cx, win, "inside").expect("the name shows in the dialog");
    let panel = stood(cx, win, "panel");
    assert!(
        panel.contains(&words.origin) && panel.contains(&words.bottom_right()),
        "the words lie over the dialog: {words:?} in {panel:?}"
    );
    let on_top = cx
        .update_window(win, |_, w, _| {
            let at = words.center().scale(w.scale_factor());
            whole_quads(w)
                .into_iter()
                .filter(|q| q.bounds.contains(&at) && q.content_mask.bounds.contains(&at))
                .filter(|q| q.background.as_solid().is_some_and(|c| c.a >= 1.))
                .max_by_key(|q| q.order)
                .map(|q| q.bounds.size.width.0 / w.scale_factor())
        })
        .unwrap()
        .expect("something opaque is behind the words");
    assert!(
        on_top < words.size.width.as_f32() + 40.,
        "a surface {on_top} px wide covers the name"
    );
}
