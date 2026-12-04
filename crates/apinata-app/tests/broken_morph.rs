use crate::support;

use apinata_app::command::Command;
use apinata_app::tabs::{TabKind, Tabs};
use apinata_core::ItemPath;
use gpui_kit::TestAppContext;
use std::path::Path;
use support::*;

const BROKEN: &str = "info: [\n";

fn kinds(tabs: &Tabs) -> Vec<(u64, TabKind, bool, bool)> {
    (tabs.entries().iter())
        .map(|e| (e.id.0, e.kind.clone(), e.pinned, e.preview))
        .collect()
}

#[test]
fn tabs_turn_into_what_their_file_now_is_in_place() {
    let root = Path::new("/c");
    let mut tabs = Tabs::new();
    let a = tabs.open(root, TabKind::Request(ip("a.yml")), false);
    tabs.set_pinned(a, true);
    let b = tabs.open(root, TabKind::Broken(ip("b.yml")), true);
    tabs.morph_broken(
        root,
        |i: &ItemPath| i.as_str() == "b.yml",
        |i: &ItemPath| i.as_str() == "a.yml",
    );
    assert_eq!(
        kinds(&tabs),
        [
            (a.0, TabKind::Broken(ip("a.yml")), true, false),
            (b.0, TabKind::Request(ip("b.yml")), false, true),
        ]
    );
}

#[test]
fn a_tab_that_turns_into_one_already_open_closes() {
    let root = Path::new("/c");
    let mut tabs = Tabs::new();
    let request = tabs.open(root, TabKind::Request(ip("x.yml")), false);
    tabs.open(root, TabKind::Broken(ip("x.yml")), false);
    tabs.morph_broken(root, |i| i.as_str() == "x.yml", |_| false);
    assert_eq!(
        kinds(&tabs),
        [(request.0, TabKind::Request(ip("x.yml")), false, false)]
    );
}

#[test]
fn another_collections_tabs_are_left_alone() {
    let mut tabs = Tabs::new();
    tabs.open(Path::new("/other"), TabKind::Request(ip("a.yml")), false);
    tabs.morph_broken(Path::new("/c"), |_| false, |_| true);
    assert_eq!(kinds(&tabs)[0].1, TabKind::Request(ip("a.yml")));
}

fn reload(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &Path,
    rel: &str,
) {
    let path = root.join(rel);
    ws.update(cx, |w, cx| w.send(root, Command::Reload(vec![path]), cx));
    cx.run_until_parked();
}

fn kind_of(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    tab: apinata_app::tabs::TabId,
) -> Option<TabKind> {
    ws.read_with(cx, |w, _| w.tabs().get(tab).map(|e| e.kind.clone()))
}

#[gpui_kit::test]
fn a_clean_request_whose_file_breaks_becomes_a_broken_tab_and_back(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let rel = "a.yml".to_owned();
    let tab = open_tab(cx, &ws, &root, &rel);
    let good = std::fs::read_to_string(root.join(&rel)).unwrap();
    std::fs::write(root.join(&rel), BROKEN).unwrap();
    reload(cx, &ws, &root, &rel);
    assert_eq!(kind_of(cx, &ws, tab), Some(TabKind::Broken(ip(&rel))));
    std::fs::write(root.join(&rel), good).unwrap();
    reload(cx, &ws, &root, &rel);
    assert_eq!(kind_of(cx, &ws, tab), Some(TabKind::Request(ip(&rel))));
    let count = ws.read_with(cx, |w, _| w.tabs().entries().len());
    assert_eq!(count, 1);
}

#[gpui_kit::test]
fn a_request_with_unsaved_edits_keeps_its_tab_when_the_file_breaks(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let rel = "a.yml".to_owned();
    let tab = open_tab(cx, &ws, &root, &rel);
    ws.update(cx, |w, cx| {
        w.send(&root, edit_url(&rel, "http://x/edited"), cx)
    });
    cx.run_until_parked();
    std::fs::write(root.join(&rel), BROKEN).unwrap();
    reload(cx, &ws, &root, &rel);
    assert_eq!(kind_of(cx, &ws, tab), Some(TabKind::Request(ip(&rel))));
}
