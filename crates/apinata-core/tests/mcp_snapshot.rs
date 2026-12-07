//! An MCP item's snapshot is scrubbed like an HTTP one: the masking passes find its `mcp`
//! mapping, and its env rows are masked by name like headers.

use crate::websocket_corpus::staged;

use apinata_core::RequestFile;

const MCP: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  env:\n    - name: API_TOKEN\n      value: lit-env-4\n    - name: GITHUB_TOKEN\n      value: \"{{gh}}\"\n    - name: NODE_ENV\n      value: development\n  url: http://u:lit-pass-1@localhost:3000/mcp?token=lit-token-2\n  headers:\n    - name: x-api-key\n      value: lit-key-3\n    - name: Accept\n      value: \"*/*\"\n  auth:\n    type: bearer\n    token: lit-bearer-5\n";

#[test]
fn an_mcp_snapshot_hides_its_credentials() {
    let (_d, path) = staged(MCP);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    assert!(
        snap.mask_credentials_by_name(),
        "the pass found the mcp mapping"
    );
    let json = snap.to_json();
    for literal in [
        "lit-pass-1",
        "lit-token-2",
        "lit-key-3",
        "lit-env-4",
        "lit-bearer-5",
    ] {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    for kept in ["*/*", "development", "{{gh}}"] {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    let again = json.clone();
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), again);
}
