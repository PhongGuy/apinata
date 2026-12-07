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

const STDIO: &str = "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"env API_KEY=lit-cmd-6 node\"\n  args:\n    - server.js\n    - --token\n    - lit-arg-7\n    - --api-key=lit-arg-8\n    - \"Bearer lit-arg-9\"\n    - --port\n    - 8080\n    - \"--secret={{s}}\"\n  env:\n    - name: API_TOKEN\n      value: 123456789\n    - name: NODE_ENV\n      value: development\n";

#[test]
fn a_stdio_snapshot_hides_credentials_in_its_command_args_and_numeric_env() {
    let (_d, path) = staged(STDIO);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    assert!(snap.mask_credentials_by_name(), "the pass masked something");
    let json = snap.to_json();
    for literal in [
        "lit-cmd-6",
        "lit-arg-7",
        "lit-arg-8",
        "lit-arg-9",
        "123456789",
    ] {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    for kept in [
        "env API_KEY=",
        " node",
        "server.js",
        "--token",
        "--api-key=",
        "8080",
        "{{s}}",
        "development",
    ] {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    let again = json.clone();
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), again);
}

const STDIO_MORE: &str = "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"npx mcp-remote --api-key\"\n  args:\n    - lit-carry-10\n    - \"https://h/mcp?token=lit-url-11\"\n    - \"https://h/mcp?x=1&api_key=lit-url-12\"\n    - \"--url=https://h/mcp?token=lit-url-13\"\n    - \"X-Api-Key: lit-header-14\"\n    - \"Authorization: Token lit-header-15\"\n    - \"Accept: */*\"\n  env:\n    - name: STRIPE_SECRET\n      value: true\n";

#[test]
fn a_stdio_snapshot_hides_url_queries_headers_and_a_carried_flag_value() {
    let (_d, path) = staged(STDIO_MORE);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    assert!(snap.mask_credentials_by_name(), "the pass masked something");
    let json = snap.to_json();
    for literal in [
        "lit-carry-10",
        "lit-url-11",
        "lit-url-12",
        "lit-url-13",
        "lit-header-14",
        "lit-header-15",
        "true",
    ] {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    for kept in [
        "npx mcp-remote --api-key",
        "https://h/mcp?token=",
        "x=1&api_key=",
        "--url=https://h/mcp?token=",
        "X-Api-Key: ",
        "Authorization: ",
        "Accept: */*",
    ] {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    let again = json.clone();
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), again);
}
