//! Large bodies show a fixed-width line-number gutter.

use crate::support;
use crate::support::Opened as _;

use apinata_app::body_view::{BodyView, Shown, gutter_digits};
use gpui_kit::component::Theme;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, TestAppContext, WindowOptions};
use support::*;
use wiremock::ResponseTemplate;

#[test]
fn digits_grow_with_the_line_count() {
    for (lines, digits) in [
        (0, 1),
        (1, 1),
        (9, 1),
        (10, 2),
        (99, 2),
        (100, 3),
        (30_000, 5),
    ] {
        assert_eq!(gutter_digits(lines), digits, "{lines}");
    }
}

#[gpui_kit::test]
fn every_row_has_a_line_number_of_one_width(cx: &mut TestAppContext) {
    let body = vec!["line"; 30_000].join("\n");
    let s = send_once(cx, ResponseTemplate::new(200).set_body_string(body), "");
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let r = s.result.clone();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(r), w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(view.read_with(cx, |v, _| v.shown()), Shown::Lines(30_000));
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let first = w.find(("line-number", 0usize)).bounds();
        let second = w.find(("line-number", 1usize)).bounds();
        assert_eq!(first.size.width, second.size.width);
        assert!(first.size.width > gpui_kit::px(0.));
        assert!(second.top() >= first.bottom(), "one number per row");
    })
    .unwrap();
}

#[gpui_kit::test]
fn rows_follow_the_mono_font_size(cx: &mut TestAppContext) {
    let s = send_once(
        cx,
        ResponseTemplate::new(200).set_body_string(vec!["line"; 30_000].join("\n")),
        "",
    );
    support::init(cx);
    // The gutter is sized from the mono font size, so the digits must draw at it too.
    let mut heights = Vec::new();
    for size in [10., 30.] {
        cx.update(|cx| Theme::update(cx, |t| t.mono_font_size = gpui_kit::px(size)));
        let (win, view) = cx
            .update(|cx| {
                gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                    cx.new(|cx| BodyView::new(w, cx))
                })
            })
            .opened(cx)
            .unwrap();
        let r = s.result.clone();
        cx.update_window(win, |_, w, cx| {
            view.update(cx, |v, cx| v.show(Some(r), w, cx))
        })
        .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            heights.push(w.find(("line-number", 0usize)).bounds().size.height);
        })
        .unwrap();
    }
    assert!(heights[1] > heights[0], "{heights:?}");
}

#[test]
fn the_gutter_follows_the_fonts_digit_advance_not_an_estimate() {
    use apinata_app::body_view::digit_gutter;
    use gpui_kit::{TestDispatcher, px};
    let mut cx = TestAppContext::build_with_text_system(
        TestDispatcher::new(0),
        None,
        // Digits 0.8 em wide, where the stock text system gives 0.6 em.
        std::sync::Arc::new(StubText {
            glyph_advance: 800.0,
            ..StubText::default()
        }),
    );
    let s = send_once(
        &mut cx,
        ResponseTemplate::new(200).set_body_string(vec!["line"; 30_000].join("\n")),
        "",
    );
    support::init(&mut cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(&cx)
        .unwrap();
    let r = s.result.clone();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(r), w, cx))
    })
    .unwrap();
    frame(&mut cx, win);
    cx.update_window(win, |_, w, cx| {
        use gpui_kit::component::ActiveTheme as _;
        let size = cx.theme().mono_font_size;
        let pad = apinata_app::style::resolve(apinata_app::style::SPACE_2, w);
        w.render_frame(cx);
        let got = w.find(("line-number", 0usize)).bounds().size.width;
        let want = digit_gutter(size * 0.8, 5, pad);
        assert!((got - want).abs() <= px(0.5), "{got:?} against {want:?}");
    })
    .unwrap();
}
