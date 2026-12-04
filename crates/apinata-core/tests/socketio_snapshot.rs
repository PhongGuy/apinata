//! A Socket.IO item's snapshot is scrubbed like an HTTP one: the masking passes find its
//! `socketio` mapping.

use crate::websocket_corpus::staged;

use apinata_core::RequestFile;

const SIO: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://u:lit-pass-1@localhost:3000/?token=lit-token-2\n  headers:\n    - name: x-api-key\n      value: lit-key-3\n    - name: Accept\n      value: \"*/*\"\n  auth: inherit\n";

#[test]
fn a_socketio_snapshot_hides_its_credentials() {
    let (_d, path) = staged(SIO);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    assert!(
        snap.mask_credentials_by_name(),
        "the pass found the socketio mapping"
    );
    let json = snap.to_json();
    for literal in ["lit-pass-1", "lit-token-2", "lit-key-3"] {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    assert!(json.contains("*/*"), "{json}");
    let again = json.clone();
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), again);
}
