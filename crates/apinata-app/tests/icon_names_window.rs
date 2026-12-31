//! The icon buttons around the request, in the title bar, the sidebar and the environments tab,
//! show their names to the keyboard.

use crate::icon_names::{key_to, popup, step, stood};
use crate::icon_names_bars::ready;
use crate::support;

use apinata_app::ui;
use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Context, ElementId, Entity, TestAppContext, VisualTestContext, Window, WindowOptions, div, px,
    size,
};
use support::*;

#[gpui_kit::test]
fn the_app_menu_shows_its_name_until_it_opens(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    key_to(cx, s.win, "app-menu");
    let (tip, button) = (
        popup(cx, s.win, "app-menu").expect("the app menu's name"),
        stood(cx, s.win, "app-menu"),
    );
    assert!(tip.top() >= button.bottom(), "{tip:?} {button:?}");
    step(cx, s.win, "enter");
    next_frame(cx, s.win);
    assert!(present(cx, s.win, "popup-menu"));
    assert_eq!(popup(cx, s.win, "app-menu"), None, "its menu is open");
}

// New has its word on it in a wide sidebar and only an icon in a narrow one; the focus stays.
#[gpui_kit::test]
fn new_shows_its_name_only_while_the_word_is_gone(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, _| w.activate_window())
        .unwrap();
    let wide = |cx: &mut TestAppContext, width: f32| {
        VisualTestContext::from_window(h.win, cx).simulate_resize(size(px(width), px(700.)));
        for _ in 0..3 {
            frame(cx, h.win);
        }
    };
    wide(cx, 400.);
    key_to(cx, h.win, "sidebar-new");
    for (width, shows) in [(400., false), (150., true), (400., false)] {
        wide(cx, width);
        assert!(ring_on(cx, h.win, "sidebar-new"), "at {width}");
        assert_eq!(
            popup(cx, h.win, "sidebar-new").is_some(),
            shows,
            "at {width}"
        );
    }
}

#[gpui_kit::test]
fn the_environment_menu_shows_its_name(cx: &mut TestAppContext) {
    let dev = "name: dev\nvariables:\n  - name: host\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", dev)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = env_editor(cx, &ws, &root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    key_to(cx, win, "env-more");
    assert!(popup(cx, win, "env-more").is_some());
}

// A swatch is a drawn dot, so its colour's name is nowhere on screen.
#[gpui_kit::test]
fn every_colour_swatch_shows_its_name(cx: &mut TestAppContext) {
    let dev = "name: dev\nvariables:\n  - name: host\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", dev)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = env_editor(cx, &ws, &root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    VisualTestContext::from_window(win, cx).simulate_resize(size(px(1280.), px(800.)));
    frame(cx, win);
    let ids: [ElementId; 2] = ["env-swatch-none".into(), ("env-swatch", 0usize).into()];
    for id in ids {
        let before = stood(cx, win, id.clone()).size;
        key_to(cx, win, id.clone());
        // Tab onto a swatch may scroll it into view, which takes one more frame.
        frame(cx, win);
        assert!(popup(cx, win, id.clone()).is_some(), "{id:?}");
        assert_eq!(stood(cx, win, id.clone()).size, before, "{id:?}");
    }
}

// The lock is a checkbox drawn as an icon, so it needs its name as an icon button does.
#[gpui_kit::test]
fn a_variables_lock_shows_its_name_until_escape(cx: &mut TestAppContext) {
    let dev = "name: dev\nvariables:\n  - name: host\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", dev)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = env_editor(cx, &ws, &root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    VisualTestContext::from_window(win, cx).simulate_resize(size(px(1280.), px(800.)));
    frame(cx, win);
    let lock = ("env-secret", 0usize);
    let before = stood(cx, win, lock).size;
    key_to(cx, win, lock);
    frame(cx, win);
    assert!(popup(cx, win, lock).is_some());
    assert_eq!(stood(cx, win, lock).size, before);
    let held = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, w, _| {
            let lock = w.find(lock);
            (lock.label().map(str::to_owned), lock.checked())
        })
        .unwrap()
    };
    assert_eq!(held(cx), (Some("Secret".into()), Some(false)));
    step(cx, win, "escape");
    assert_eq!(popup(cx, win, lock), None);
    assert!(ring_on(cx, win, lock), "the focus stays");
    assert_eq!(held(cx), (Some("Secret".into()), Some(false)));
    assert_eq!(stood(cx, win, lock).size, before);
    let saved = std::fs::read_to_string(root.join("environments/dev.yml")).unwrap();
    assert_eq!(saved, dev);
}

const LOCKED: &str = "Save or discard changes first";

// A lock beside an icon button with the same tooltip, and a box with a word of its own.
struct Locks {
    disabled: bool,
}

impl Render for Locks {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let words = if self.disabled { LOCKED } else { "Make secret" };
        div()
            .size_full()
            .p_16()
            .flex()
            .gap_4()
            .child(
                ui::lock_toggle("lock", false)
                    .disabled(self.disabled)
                    .tooltip(words),
            )
            .child(
                ui::IconButton::new("like")
                    .icon(IconName::Close)
                    .tooltip(words),
            )
            .child(
                ui::checkbox("box", false)
                    .label("Remember")
                    .tooltip("Remember it"),
            )
    }
}

// One that is locked while it has the focus keeps it, and its name turns into the reason.
#[gpui_kit::test]
fn a_locks_name_is_its_tooltip_and_a_box_with_words_has_none(cx: &mut TestAppContext) {
    support::init(cx);
    let (win, view): (_, Entity<Locks>) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Locks { disabled: false })
            })
        })
        .opened(cx)
        .unwrap();
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    let mut like = Vec::new();
    for disabled in [true, false] {
        view.update(cx, |v, cx| {
            v.disabled = disabled;
            cx.notify();
        });
        frame(cx, win);
        key_to(cx, win, "like");
        like.push(popup(cx, win, "like").expect("the button's name").size);
    }
    key_to(cx, win, "lock");
    let name = popup(cx, win, "lock").expect("the lock's name").size;
    assert_eq!(name, like[1]);
    view.update(cx, |v, cx| {
        v.disabled = true;
        cx.notify();
    });
    frame(cx, win);
    assert!(ring_on(cx, win, "lock"), "the focus stays");
    let reason = popup(cx, win, "lock").expect("the reason").size;
    assert_eq!(reason, like[0]);
    assert!(reason.width > name.width);
    key_to(cx, win, "box");
    assert_eq!(popup(cx, win, "box"), None);
}
