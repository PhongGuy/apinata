//! A gRPC tab edits its assertions in the Assertions section, as an HTTP tab does.

use crate::support::*;

use apinata_app::request_editor::{RequestEditor, Section};
use apinata_core::Assertion;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

const GRPC: &str = "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://127.0.0.1:1\n  method: /pkg.Service/Call\n";

/// `g.yml` open in a real tab on its Assertions section; returns the collection, app and editor.
fn open_grpc(cx: &mut TestAppContext) -> (TempDir, Started, Entity<RequestEditor>) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", GRPC)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("g.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    });
    e.update(cx, |e, cx| e.show(Section::Assertions, cx));
    frame(cx, s.win);
    (col, s, e)
}

fn add(cx: &mut TestAppContext, s: &Started, e: &Entity<RequestEditor>, a: &Assertion) {
    cx.update_window(s.win, |_, w, cx| {
        let section = e.read(cx).assertions().clone();
        section.update(cx, |sec, cx| sec.add_assertion(a, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_grpc_assertion_row_hints_at_the_status(cx: &mut TestAppContext) {
    let (_col, _s, e) = open_grpc(cx);
    let a = cx.read(|app| e.read(app).assertions().clone());
    let input = a
        .read_with(cx, |a, _| a.expression_input(0).cloned())
        .unwrap();
    let hint = input.read_with(cx, |i, _| i.presentation().placeholder().to_string());
    assert_eq!(hint, "Expression, e.g. res.status");
}

#[gpui_kit::test]
fn an_assertion_added_on_a_grpc_tab_saves(cx: &mut TestAppContext) {
    let (col, s, e) = open_grpc(cx);
    add(
        cx,
        &s,
        &e,
        &Assertion::new("res.status", "eq", Some("0".into())),
    );
    assert_eq!(view_of(cx, &s.ws, &s.root, "g.yml").assertions.len(), 1);
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("g.yml");
    wait_real(cx, |_| {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("assertions:")
    });
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved.ends_with(
            "\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n"
        ),
        "{saved}"
    );
}

#[gpui_kit::test]
fn typing_in_a_grpc_assertion_is_undone(cx: &mut TestAppContext) {
    let (_col, s, e) = open_grpc(cx);
    add(
        cx,
        &s,
        &e,
        &Assertion::new("res.status", "eq", Some("0".into())),
    );
    frame(cx, s.win);
    type_at_end(cx, s.win, Some("assertions"), ("as-value", 0usize), "1");
    cx.run_until_parked();
    let value = |cx: &mut TestAppContext| {
        view_of(cx, &s.ws, &s.root, "g.yml").assertions[0]
            .value()
            .map(str::to_owned)
    };
    assert_eq!(value(cx).as_deref(), Some("01"));
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(value(cx).as_deref(), Some("0"));
}
