//! A gRPC item's Metadata section marks a value the call would refuse, with the call's reason,
//! before anything is sent.

use crate::support::*;

use apinata_app::request_editor::Section;
use apinata_core::grpc_metadata_value_refusal;
use gpui_kit::AppContext;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;

// Rows: 0 non-ASCII text, 1 plain ASCII, 2 a valid `-bin` value, 3 a placeholder whose secret
// value is non-ASCII, 4 a non-ASCII row that is off.
const G: &str = "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://127.0.0.1:9\n  method: /demo.Demo/Get\n  metadata:\n    - name: x-note\n      value: café\n    - name: x-plain\n      value: plain\n    - name: x-sig-bin\n      value: AAECAw\n    - name: x-city\n      value: \"{{city}}\"\n    - name: x-off\n      value: é\n      disabled: true\n  message: '{}'\n";

const ENV: &str = "name: dev\nvariables:\n  - name: city\n    value: \"\"\n    secret: true\n";

const H: &str = "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/\"\n  headers:\n    - name: X-Note\n      value: café\n";

/// The reason each of the first `rows` value cells is marked with, `None` when unmarked.
fn value_marks(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    rows: usize,
) -> Vec<Option<String>> {
    cx.update_window(win, |_, w, _| {
        (0..rows)
            .map(|ix| {
                w.within("headers")
                    .try_find(("kv-value-invalid-icon", ix))
                    .map(|e| e.label().unwrap_or_default().to_owned())
            })
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_non_ascii_metadata_value_is_marked_with_the_calls_reason(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        ("g.yml", G),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = editor_for(cx, &ws, &root, "g.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Headers as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    let reason = grpc_metadata_value_refusal("x-note", "café").map(|e| e.to_string());
    assert!(reason.is_some());
    assert_eq!(value_marks(cx, win, 5), [reason, None, None, None, None]);
}

// Rows: 0 a `-bin` value that is not base64, 1 one with a placeholder, 2 a name with a
// placeholder, 3 a bad `-bin` row that is off, 4 padded base64.
const BIN: &str = "info:\n  name: b\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: grpc://127.0.0.1:9\n  method: /demo.Demo/Get\n  metadata:\n    - name: x-sig-bin\n      value: not base64!\n    - name: x-tok-bin\n      value: \"AA{{city}}\"\n    - name: \"x-{{city}}\"\n      value: café\n    - name: x-off-bin\n      value: café\n      disabled: true\n    - name: x-raw-bin\n      value: AAECAw==\n  message: '{}'\n";

#[gpui_kit::test]
fn a_bin_value_that_is_not_base64_is_marked_with_the_calls_reason(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        ("b.yml", BIN),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = editor_for(cx, &ws, &root, "b.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Headers as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    let reason = grpc_metadata_value_refusal("x-sig-bin", "not base64!").map(|e| e.to_string());
    assert!(reason.is_some());
    assert_eq!(value_marks(cx, win, 5), [reason, None, None, None, None]);
}

#[gpui_kit::test]
fn an_http_header_value_is_never_marked_as_metadata(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("h.yml", H)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = editor_for(cx, &ws, &root, "h.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Headers as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(value_marks(cx, win, 1), [None]);
}
