//! Every case of the WebSocket parity corpus: the bytes after the matching Apinata edit.

use crate::websocket_corpus::{cases, expected, normalized, source, staged};

use apinata_core::{AuthSpec, EditError, KeyValue, RequestFile, WsSettings};
use std::fs;

fn edit(id: &str, r: &mut RequestFile) {
    let ok = |res: Result<(), EditError>| res.expect(id);
    let bearer = || AuthSpec::Bearer {
        token: "{{token}}".into(),
    };
    match id {
        _ if id.starts_with("ws-name-") => r.set_name("renamed"),
        "ws-url-set" => r.set_url("wss://api.example.com/ws?token={{t}}"),
        "ws-headers-set" => {
            let mut off = KeyValue::new("x-off", "1");
            off.enabled = false;
            ok(r.set_headers(vec![KeyValue::new("Sec-WebSocket-Protocol", "chat"), off]));
        }
        "ws-auth-inherit" => r.set_auth(AuthSpec::Inherit),
        "ws-auth-add" | "ws-auth-bearer" => r.set_auth(bearer()),
        "ws-legacy-auth-none" => r.set_auth(AuthSpec::None),
        "ws-settings-set" => ok(r.set_ws_settings(WsSettings::new(1500, 10000))),
        "ws-settings-zero" => ok(r.set_ws_settings(WsSettings::new(0, 0))),
        "ws-add-to-flat" | "ws-add-to-empty" | "ws-add-to-list" => {
            r.add_ws_message().expect(id);
        }
        "ws-rename-flat" => ok(r.rename_ws_message(0, "  greet  ")),
        "ws-rename-blank" => ok(r.rename_ws_message(0, "   ")),
        "ws-remove-first" => ok(r.remove_ws_message(0)),
        "ws-remove-all" => {
            ok(r.remove_ws_message(1));
            ok(r.remove_ws_message(0));
        }
        "ws-reorder" => ok(r.move_ws_message(2, 0)),
        "ws-select" => ok(r.select_ws_message(2)),
        "ws-select-flat" => ok(r.select_ws_message(0)),
        "ws-type-set" => ok(r.set_ws_message_type(1, "xml")),
        "ws-data-set" => ok(r.set_ws_message_data(0, "{\n  \"action\": \"{{verb}}\"\n}")),
        "ws-data-flat" => ok(r.set_ws_message_data(0, "plain")),
        "ws-data-clear-flat" => ok(r.set_ws_message_data(0, "  ")),
        "ws-unknown-type-data" => ok(r.set_ws_message_data(0, "CgVieWU=")),
        other => panic!("no Apinata edit for {other}"),
    }
}

#[test]
fn every_edit_case_writes_the_reference_bytes() {
    let mut failures = Vec::new();
    let mut ran = 0;
    for case in cases() {
        // `ws-list-to-flat` is unreachable through setters; ws_edit's unit test pins it.
        let Some(fixture) = case.fixture.filter(|_| case.id != "ws-list-to-flat") else {
            continue;
        };
        let (_dir, path) = staged(&normalized(&fixture));
        let mut r = RequestFile::load(&path).expect("loads");
        edit(&case.id, &mut r);
        r.save().expect("saves");
        let actual = fs::read_to_string(&path).expect("read back");
        if actual != expected(&case.id) {
            failures.push(format!(
                "{}\n  expected {:?}\n  actual   {actual:?}",
                case.id,
                expected(&case.id)
            ));
        }
        ran += 1;
    }
    assert_eq!(ran, 31, "every case with a fixture ran");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_source_loads_clean_and_saves_unchanged() {
    for case in cases() {
        let Some(rel) = case.fixture else { continue };
        for text in [source(&rel), normalized(&rel)] {
            let (_dir, path) = staged(&text);
            let mut r = RequestFile::load(&path).expect("loads");
            assert!(!r.is_dirty(), "{rel}");
            r.save().expect("saves");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "{rel}");
        }
    }
}
