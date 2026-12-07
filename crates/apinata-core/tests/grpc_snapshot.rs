//! A gRPC item's snapshot is scrubbed like an HTTP one: the masking passes find its `grpc`
//! mapping, and its metadata rows are masked by name and shape like headers.

use crate::websocket_corpus::staged;

use apinata_core::RequestFile;

const GRPC: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://u:lit-pass-1@localhost:50051/api?token=lit-token-2\n  method: /pkg.Svc/Call\n  metadata:\n    - name: x-api-key\n      value: lit-key-3\n    - name: x-auth\n      value: Bearer lit-bearer-4\n    - name: x-trace\n      value: abc\n    - name: x-api-token\n      value: \"{{tok}}\"\n  auth:\n    type: basic\n    username: ada\n    password: lit-pass-5\n";

#[test]
fn a_grpc_snapshot_hides_its_credentials() {
    let (_d, path) = staged(GRPC);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    assert!(
        snap.mask_credentials_by_name(),
        "the pass found the grpc mapping"
    );
    let json = snap.to_json();
    for literal in [
        "lit-pass-1",
        "lit-token-2",
        "lit-key-3",
        "lit-bearer-4",
        "lit-pass-5",
    ] {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    for kept in ["abc", "{{tok}}", "/pkg.Svc/Call", "localhost:50051"] {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    let again = json.clone();
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), again);
}
