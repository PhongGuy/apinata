//! A send that failed with no response still shows the request's warnings under its error,
//! so a hidden character in a request whose token could not be fetched is not lost.

use crate::support;
use crate::support::Opened as _;

use apinata_app::response_pane::ResponsePane;
use apinata_core::{RequestResult, RunError};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, Pixels, ScrollDelta,
    TestAppContext, WindowOptions, point, px, size,
};
use std::sync::Arc;
use support::*;
use wiremock::ResponseTemplate;

const CLIENT_SECRET: &str = "cs-77aa-SECRET";

const IN_URL: &str = "Hidden character U+202E in the URL";
const IN_VALUE: &str = "Hidden character U+200B in the value of header \"X-Token\"";

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

/// A GET with a hidden character in its URL and in `X-Token`, then `rest` under `http:`.
fn marked(url: &str, rest: &str) -> String {
    format!(
        "{}  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n{rest}",
        request("a", &format!("{url}/a\u{202e}b"))
    )
}

/// Sends `a.yml` of a collection holding `text` and shows its result in a pane.
fn sent(
    cx: &mut TestAppContext,
    text: &str,
) -> (Arc<RequestResult>, AnyWindowHandle, Entity<ResponsePane>) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", text)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    assert!(model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    (result, win, view)
}

/// The labels of the pane's warning rows, in order.
fn rows(cx: &mut TestAppContext, win: AnyWindowHandle) -> Vec<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        (0..16usize)
            .map_while(|ix| w.try_find(("response-warning", ix)))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_failed_token_fetch_shows_the_hidden_character_warnings(cx: &mut TestAppContext) {
    http_ready(cx);
    // Every request, the token request included, is answered 401.
    let server = mock_server(cx, ResponseTemplate::new(401));
    let uri = server.uri();
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{uri}/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n"
    );
    let (result, win, view) = sent(cx, &marked(&uri, &auth));
    assert!(
        matches!(result.error, Some(RunError::OAuth2(_))),
        "{:?}",
        result.error
    );
    assert!(result.response.is_none());
    let lines = view.read_with(cx, |p, cx| p.warnings(cx));
    assert_eq!(lines, [IN_URL, IN_VALUE]);
    assert!(present(cx, win, "response-error"));
    assert_eq!(rows(cx, win), [IN_URL, IN_VALUE]);
    assert!(lines.iter().all(|line| !line.contains(CLIENT_SECRET)));
    assert!(!format!("{result:?}").contains(CLIENT_SECRET));
}

#[gpui_kit::test]
fn a_failed_connect_shows_the_warnings_under_its_error(cx: &mut TestAppContext) {
    http_ready(cx);
    let (result, win, _view) = sent(cx, &marked(&closed_port(), ""));
    assert!(
        matches!(result.error, Some(RunError::Exec(_))),
        "{:?}",
        result.error
    );
    assert!(result.response.is_none());
    assert!(present(cx, win, "response-error"));
    assert_eq!(rows(cx, win), [IN_URL, IN_VALUE]);
}

#[gpui_kit::test]
fn a_failed_send_without_warnings_shows_no_warning_row(cx: &mut TestAppContext) {
    http_ready(cx);
    let text = request("a", &format!("{}/ok", closed_port()));
    let (result, win, _view) = sent(cx, &text);
    assert!(result.response.is_none());
    assert!(present(cx, win, "response-error"));
    assert_eq!(rows(cx, win), [] as [&str; 0]);
}

/// Scrolls the error block by `dy` and draws again.
fn scroll_error(cx: &mut TestAppContext, win: AnyWindowHandle, dy: Pixels) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.scroll("response-error", ScrollDelta::Pixels(point(px(0.), dy)), cx);
    })
    .unwrap();
    frame(cx, win);
}

/// Scrolls the error block from its top until `id` is in view, and returns where it then sits
/// with the block's own bounds.
fn brought_into_view(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId> + Clone,
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    scroll_error(cx, win, px(4000.));
    let block = bounds_of(cx, win, "response-error");
    let at = bounds_of(cx, win, id.clone());
    if at.bottom() > block.bottom() {
        scroll_error(cx, win, block.bottom() - at.bottom());
    }
    (bounds_of(cx, win, id), block)
}

#[gpui_kit::test]
fn nine_warning_lines_scroll_with_the_error_block_in_a_short_pane(cx: &mut TestAppContext) {
    http_ready(cx);
    let mut text = request("a", &format!("{}/ok", closed_port()));
    text.push_str("  headers:\n");
    for i in 0..9 {
        text.push_str(&format!("    - name: X-{i}\n      value: \"a\u{200b}b\"\n"));
    }
    let (_result, win, _view) = sent(cx, &text);
    cx.simulate_window_resize(win, size(px(600.), px(300.)));
    frame(cx, win);
    let listed = rows(cx, win);
    assert_eq!(listed.len(), 9, "{listed:?}");
    assert_eq!(
        listed[8],
        "Hidden characters in 1 more place are not listed"
    );

    // The rows belong to the block: they sit under Retry and move when the block scrolls.
    scroll_error(cx, win, px(4000.));
    let retry = bounds_of(cx, win, "response-retry");
    let first = bounds_of(cx, win, ("response-warning", 0usize));
    assert!(first.top() >= retry.bottom(), "{first:?} {retry:?}");
    scroll_error(cx, win, px(-4000.));
    let moved = bounds_of(cx, win, ("response-warning", 0usize));
    assert!(moved.top() < first.top(), "{moved:?} {first:?}");

    // Nothing is clipped: Retry and every row can be scrolled into the block's bounds.
    let within = |at: Bounds<Pixels>, block: Bounds<Pixels>| {
        at.top() >= block.top() - px(1.) && at.bottom() <= block.bottom() + px(1.)
    };
    let (at, block) = brought_into_view(cx, win, "response-retry");
    assert!(block.size.height <= px(300.), "{block:?}");
    assert!(within(at, block), "retry {at:?} in {block:?}");
    for ix in 0..9usize {
        let (at, block) = brought_into_view(cx, win, ("response-warning", ix));
        assert!(within(at, block), "row {ix} {at:?} in {block:?}");
    }
}

/// The error title's offset from the icon, and the gaps above the icon and below `last`.
fn block_layout(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    last: impl Into<ElementId>,
) -> (Pixels, Pixels, Pixels) {
    cx.simulate_window_resize(win, size(px(700.), px(600.)));
    frame(cx, win);
    let block = bounds_of(cx, win, "response-error");
    let icon = bounds_of(cx, win, "response-error-icon");
    let title = bounds_of(cx, win, "response-error-title");
    let last = bounds_of(cx, win, last);
    (
        title.top() - icon.top(),
        icon.top() - block.top(),
        block.bottom() - last.bottom(),
    )
}

#[gpui_kit::test]
fn one_warning_keeps_the_error_block_centred(cx: &mut TestAppContext) {
    http_ready(cx);
    let plain = request("a", &format!("{}/ok", closed_port()));
    let (_result, win, _view) = sent(cx, &plain);
    let (title_plain, above, below) = block_layout(cx, win, "response-retry");
    assert!((above - below).abs() <= px(2.), "{above:?} {below:?}");

    let warned = format!("{plain}  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n");
    let (_result, win, _view) = sent(cx, &warned);
    assert_eq!(rows(cx, win).len(), 1);
    let (title, above, below) = block_layout(cx, win, ("response-warning", 0usize));
    assert_eq!(title, title_plain);
    assert!((above - below).abs() <= px(2.), "{above:?} {below:?}");
}
