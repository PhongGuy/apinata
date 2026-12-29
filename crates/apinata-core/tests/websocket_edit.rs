//! Shared edits on WebSocket requests write the reference bytes.

use crate::common;
use crate::websocket_corpus::{expected, normalized, source, staged};

use apinata_core::{
    Assertion, AuthSpec, BodySpec, Collection, DropTarget, EditError, ItemPath, KeyValue, Param,
    ParamKind, PostResponseVar, ReplaceScope, RequestFile, RequestKind, SaveError, SearchOptions,
    TreeError, WsSettings,
};
use std::fs;

const FLAT: &str = "synthetic/ws-flat.yml";
const UNKNOWN: &str = "synthetic/ws-unknown-type.yml";
const LEGACY: &str = "synthetic/ws-legacy-auth.yml";
const REF1: &str = "reference/ws-single-msg.yml";
const WITH_PARAMS: &str = "info:\n  name: p\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://old.test/ws?a=1\n  params:\n    - name: a\n      value: \"1\"\n      type: query\n  auth: inherit\n";

/// The bytes saved after `edit` on a copy of `text`.
fn edited(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    r.save().expect("saves");
    fs::read_to_string(&path).expect("read back")
}

#[test]
fn a_url_edit_writes_the_url_and_no_params() {
    let out = edited(&normalized(FLAT), |r| {
        r.set_url("wss://api.example.com/ws?token={{t}}")
    });
    assert_eq!(out, expected("ws-url-set"));
}

#[test]
fn url_edits_never_touch_a_hand_written_params_block() {
    let want = WITH_PARAMS.replace("?a=1", "?b=2");
    assert_eq!(
        edited(WITH_PARAMS, |r| r.set_url("ws://old.test/ws?b=2")),
        want
    );
    let dir = common::write_tree(&[("opencollection.yml", common::ROOT), ("p.yml", WITH_PARAMS)]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let report = c
        .replace("a=1", "b=2", &SearchOptions::default(), ReplaceScope::all())
        .expect("replaces");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(fs::read_to_string(dir.path().join("p.yml")).unwrap(), want);
}

#[test]
fn new_headers_land_after_the_url() {
    let out = edited(&normalized(REF1), |r| {
        let mut off = KeyValue::new("x-off", "1");
        off.enabled = false;
        r.set_headers(vec![KeyValue::new("Sec-WebSocket-Protocol", "chat"), off])
            .expect("headers");
    });
    assert_eq!(out, expected("ws-headers-set"));
}

#[test]
fn auth_edits_match_the_reference_and_a_new_key_lands_after_the_message() {
    let bearer = || AuthSpec::Bearer {
        token: "{{token}}".into(),
    };
    assert_eq!(
        edited(&normalized(FLAT), |r| r.set_auth(AuthSpec::Inherit)),
        expected("ws-auth-inherit")
    );
    assert_eq!(
        edited(&normalized(REF1), |r| r.set_auth(bearer())),
        expected("ws-auth-bearer")
    );
    assert_eq!(
        edited(&normalized(UNKNOWN), |r| r.set_auth(bearer())),
        expected("ws-auth-add")
    );
    assert_eq!(
        edited(&normalized(LEGACY), |r| r.set_auth(AuthSpec::None)),
        expected("ws-legacy-auth-none")
    );
}

#[test]
fn the_legacy_runtime_auth_moves_under_websocket_after_the_message() {
    let (_dir, path) = staged(&source(LEGACY));
    let r = RequestFile::load(&path).expect("loads");
    assert!(!r.is_dirty(), "the migration alone writes nothing");
    assert_eq!(
        r.auth(),
        AuthSpec::Bearer {
            token: "{{token}}".into()
        }
    );
    assert_eq!(
        edited(&source(LEGACY), |r| r.set_name("renamed")),
        expected("ws-name-ws-legacy-auth")
    );
    assert_eq!(
        edited(&source(LEGACY), |r| r.set_auth(AuthSpec::None)),
        expected("ws-legacy-auth-none")
    );
}

const NOSET: &str = "synthetic/ws-no-settings.yml";

#[test]
fn settings_read_with_zero_defaults() {
    let read = |text: &str| {
        let (_d, path) = staged(text);
        RequestFile::load(&path).expect("loads").ws_settings()
    };
    assert_eq!(read(&normalized(FLAT)), WsSettings::new(5000, 30000));
    assert_eq!(read(&source(NOSET)), WsSettings::new(0, 0));
}

#[test]
fn a_settings_edit_writes_both_keys_with_or_without_a_block() {
    let set = |r: &mut RequestFile| r.set_ws_settings(WsSettings::new(1500, 10000)).expect("ws");
    assert_eq!(edited(&normalized(NOSET), set), expected("ws-settings-set"));
    assert_eq!(edited(&source(NOSET), set), expected("ws-settings-set"));
    let zero = |r: &mut RequestFile| r.set_ws_settings(WsSettings::new(0, 0)).expect("ws");
    assert_eq!(
        edited(&normalized(FLAT), zero),
        expected("ws-settings-zero")
    );
}

#[test]
fn an_unedited_file_without_settings_never_gains_them() {
    let raw = source(NOSET);
    assert_eq!(edited(&raw, |_| {}), raw);
    let renamed = expected("ws-name-ws-no-settings")
        .replace("\nsettings:\n  timeout: 0\n  keepAliveInterval: 0\n", "");
    assert_eq!(edited(&raw, |r| r.set_name("renamed")), renamed);
    assert_eq!(
        edited(&raw, |r| r
            .set_ws_settings(WsSettings::new(0, 0))
            .expect("ws")),
        raw
    );
}

#[test]
fn the_early_check_names_the_field_and_kind_and_records_nothing() {
    let (_dir, path) = staged(&normalized(FLAT));
    let r = RequestFile::load(&path).expect("loads");
    for field in [
        "method",
        "params",
        "body",
        "assertions",
        "post-response variables",
        "settings",
    ] {
        let e = r.http_only(field).expect_err(field);
        assert!(
            matches!(
                e,
                EditError::WrongKind {
                    kind: RequestKind::Websocket,
                    ..
                }
            ),
            "{e:?}"
        );
        assert_eq!(
            e.to_string(),
            format!("`{field}` cannot be set on WebSocket requests")
        );
    }
    assert!(!r.is_dirty());
}

#[test]
fn every_guarded_setter_makes_save_fail_naming_its_field() {
    type Edit = fn(&mut RequestFile);
    let cases: [(&str, Edit); 9] = [
        ("method", |r| r.set_method("POST")),
        ("params", |r| {
            r.set_params(vec![Param::new("a", "1", ParamKind::Query)])
        }),
        ("params", |r| r.use_url_query()),
        ("params", |r| r.use_params_query()),
        ("body", |r| r.set_body(BodySpec::Text("x".into()))),
        ("assertions", |r| {
            r.set_assertions(vec![Assertion::new("res.status", "eq", Some("200".into()))])
        }),
        ("post-response variables", |r| {
            r.set_post_response_vars(vec![PostResponseVar::new("id", "res.body.id")])
        }),
        ("settings", |r| {
            let mut s = r.settings();
            s.encode_url = !s.encode_url;
            r.set_settings(s)
        }),
        ("settings", |r| r.set_omitted_headers(["User-Agent"])),
    ];
    for (field, edit) in cases {
        let text = normalized(FLAT);
        let (_dir, path) = staged(&text);
        let mut r = RequestFile::load(&path).expect("loads");
        edit(&mut r);
        assert!(r.is_dirty(), "{field}: a refused edit never looks clean");
        let e = r.save().expect_err(field);
        assert!(
            matches!(
                e,
                SaveError::Refused {
                    kind: RequestKind::Websocket,
                    ..
                }
            ),
            "{e:?}"
        );
        let tail = format!("`{field}` cannot be set on WebSocket requests");
        assert!(e.to_string().ends_with(&tail), "{e}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text,
            "{field}: nothing written"
        );
        r.set_name("still refused");
        assert!(r.save().is_err(), "{field}: the refusal is sticky");
    }
}

#[test]
fn every_save_path_refuses_and_writes_nothing() {
    let text = normalized(FLAT);
    let dir = common::write_tree(&[("opencollection.yml", common::ROOT), ("ws.yml", &text)]);
    let path = dir.path().join("ws.yml");
    let mut c = Collection::open(dir.path()).expect("opens");
    let item = apinata_core::ItemPath::new("ws.yml").expect("item path");
    let r = c.request_mut(&item).expect("request");
    r.set_name("other edit");
    r.set_method("POST");
    let e = c
        .save_overwrite(&path)
        .expect_err("the conflict overwrite refuses too");
    assert!(
        matches!(
            e,
            SaveError::Refused {
                field: "method",
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), text, "nothing written");
    let e = c
        .request_mut(&item)
        .expect("request")
        .save()
        .expect_err("save refuses");
    assert!(matches!(e, SaveError::Refused { .. }), "{e:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn http_requests_pass_the_check_and_refuse_ws_settings() {
    let (_dir, path) =
        staged("info:\n  name: a\n  type: http\nhttp:\n  method: GET\n  url: http://x\n");
    let mut r = RequestFile::load(&path).expect("loads");
    assert!(r.http_only("method").is_ok());
    let e = r
        .set_ws_settings(WsSettings::new(1, 1))
        .expect_err("refused");
    assert_eq!(
        e.to_string(),
        "`websocket settings` cannot be set on HTTP requests"
    );
    assert!(!r.is_dirty());
    r.set_method("POST");
    r.save().expect("an HTTP request saves as before");
}

const SEQ_WS: &str =
    "info:\n  name: ws\n  type: websocket\n  seq: 2\n\nwebsocket:\n  url: ws://x.test/ws\n";

fn http_item(name: &str, seq: u64) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\n\nhttp:\n  method: GET\n  url: http://x.test\n"
    )
}

/// A collection of `a`, the WebSocket item `ws` and `b`, numbered 1 to 3, with `method` refused on `ws`.
fn refused_tree() -> (tempfile::TempDir, Collection) {
    let (a, b) = (http_item("a", 1), http_item("b", 3));
    let dir = common::write_tree(&[
        ("opencollection.yml", common::ROOT),
        ("a.yml", &a),
        ("ws.yml", SEQ_WS),
        ("b.yml", &b),
    ]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let ws = ItemPath::new("ws.yml").expect("item path");
    c.request_mut(&ws).expect("request").set_method("POST");
    (dir, c)
}

fn root_order(c: &Collection) -> Vec<String> {
    let list = c.list_items(None).expect("lists");
    list.items().iter().map(|i| i.path().to_owned()).collect()
}

fn is_method_refusal(e: &TreeError) -> bool {
    matches!(
        e,
        TreeError::Refused {
            field: "method",
            kind: RequestKind::Websocket,
            ..
        }
    )
}

#[test]
fn a_seq_rewrite_over_a_refused_item_fails_as_a_refusal() {
    let (dir, mut c) = refused_tree();
    let before = crate::tree_support::listing(dir.path());
    let moved = c.move_item(
        &ItemPath::new("b.yml").unwrap(),
        DropTarget::Before(ItemPath::new("a.yml").unwrap()),
    );
    let e = moved.expect_err("the WebSocket seq write refuses");
    assert!(is_method_refusal(&e), "{e:?}");
    assert!(
        e.to_string()
            .ends_with("`method` cannot be set on WebSocket requests"),
        "{e}"
    );
    let after = crate::tree_support::listing(dir.path());
    assert_eq!(after, before, "refused before the first write");
    let disk = Collection::open(dir.path()).expect("reopens");
    assert_eq!(root_order(&c), root_order(&disk), "memory matches the disk");
}

#[test]
fn a_refused_item_in_the_folder_left_stops_the_move() {
    let (dir, mut c) = refused_tree();
    fs::create_dir(dir.path().join("f")).expect("mkdir");
    c.reload_paths(&[dir.path().join("f")]);
    let before = crate::tree_support::listing(dir.path());
    // Without `a`, the WebSocket item would be numbered 1.
    let moved = c.move_item(
        &ItemPath::new("a.yml").unwrap(),
        DropTarget::Inside(ItemPath::new("f").unwrap()),
    );
    let e = moved.expect_err("the WebSocket seq write refuses");
    assert!(is_method_refusal(&e), "{e:?}");
    let after = crate::tree_support::listing(dir.path());
    assert_eq!(after, before, "refused before the first write");
}

#[test]
fn renaming_a_refused_item_fails_as_a_refusal() {
    let (dir, mut c) = refused_tree();
    let e = c
        .rename(&ItemPath::new("ws.yml").unwrap(), "renamed", false)
        .expect_err("the name write refuses");
    assert!(is_method_refusal(&e), "{e:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("ws.yml")).unwrap(),
        SEQ_WS
    );
}

#[test]
fn reverting_clears_the_refusal() {
    let (dir, mut c) = refused_tree();
    let path = dir.path().join("ws.yml");
    c.revert(&path).expect("reverts");
    let r = c
        .request_mut(&ItemPath::new("ws.yml").unwrap())
        .expect("request");
    assert!(!r.is_dirty());
    r.save().expect("a reverted request saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), SEQ_WS);
}

#[test]
fn only_kind_names_the_field_and_the_requests_own_kind() {
    use apinata_core::{EditError, RequestFile, RequestKind};
    let http =
        "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x.test/\n";
    let (_dir, path) = crate::websocket_corpus::staged(http);
    let r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.only_kind(RequestKind::Http, "x"), Ok(()));
    assert_eq!(
        r.only_kind(RequestKind::Websocket, "websocket"),
        Err(EditError::WrongKind {
            field: "websocket".to_owned(),
            kind: RequestKind::Http,
        })
    );
    assert!(!r.is_dirty());
}
