//! A screen reader keeps the sidebar, status bar and icon strip after a redraw of the shell,
//! and with no assistive technology connected those views are still reused from the last
//! frame. Frames are drawn the way the platform draws them; only the reference tree is refreshed.

use crate::support;

use std::collections::BTreeSet;

use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, VisualTestContext};
use support::*;

fn draw(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.draw(cx).clear(cx))
        .unwrap();
}

// The app with one request in its sidebar, drawn once.
fn launched(cx: &mut TestAppContext) -> (Started, tempfile::TempDir) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/a")),
    ]);
    let s = started(cx, &col);
    draw(cx, s.win);
    (s, col)
}

// The shell renders again while its cached children's inputs stay as they were.
fn redraw_shell(cx: &mut TestAppContext, s: &Started) {
    s.shell.update(cx, |_, cx| cx.notify());
    draw(cx, s.win);
}

// The nodes of the last tree sent to assistive technology, by element, role and label.
fn tree(cx: &mut TestAppContext, win: AnyWindowHandle) -> BTreeSet<String> {
    let json = cx
        .update_window(win, |_, w, _| w.debug_a11y_tree_json())
        .unwrap()
        .expect("a tree was sent");
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    let nodes = tree["nodes"].as_object().unwrap().values();
    nodes
        .map(|n| {
            format!(
                "{} {} {}",
                n["element_id"], n["aria"]["role"], n["aria"]["label"]
            )
        })
        .collect()
}

#[gpui_kit::test]
fn cached_views_keep_their_nodes_when_the_shell_redraws(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    draw(cx, s.win);
    // A refreshed frame rebuilds every view, so its tree is the whole window.
    cx.run_until_parked();
    cx.update_window(s.win, |_, w, cx| {
        w.refresh();
        w.draw(cx).clear(cx);
    })
    .unwrap();
    let full = tree(cx, s.win);
    // The request's sidebar row, a button of the status bar part, and the icon strip.
    for node in [
        r#""TreeItem" "a""#,
        "toggle-console",
        "strip-search",
        r#""Toolbar" "App tools""#,
    ] {
        assert!(full.iter().any(|n| n.contains(node)), "{node} in {full:#?}");
    }
    redraw_shell(cx, &s);
    redraw_shell(cx, &s);
    let after = tree(cx, s.win);
    let lost: Vec<_> = full.difference(&after).collect();
    assert!(lost.is_empty(), "the shell's redraw dropped {lost:#?}");
}

#[gpui_kit::test]
fn without_a_screen_reader_cached_views_are_reused(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let sidebar = s.shell.read_with(cx, |sh, _| sh.sidebar().clone());
    let status = s.shell.read_with(cx, |sh, _| sh.status_part().clone());
    let strip = s.shell.read_with(cx, |sh, _| sh.icon_strip().clone());
    redraw_shell(cx, &s);
    let renders = |cx: &mut TestAppContext| {
        (
            sidebar.read_with(cx, |v, _| v.renders()),
            status.read_with(cx, |v, _| v.renders()),
            strip.read_with(cx, |v, _| v.renders()),
        )
    };
    let before = renders(cx);
    redraw_shell(cx, &s);
    redraw_shell(cx, &s);
    assert_eq!(
        renders(cx),
        before,
        "the sidebar, status bar or icon strip was rebuilt"
    );
}
