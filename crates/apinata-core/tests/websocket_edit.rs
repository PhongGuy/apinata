//! Shared edits on WebSocket requests write the reference bytes.

use crate::common;
use crate::websocket_corpus::{expected, normalized, source, staged};

use apinata_core::{AuthSpec, Collection, KeyValue, ReplaceScope, RequestFile, SearchOptions};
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
