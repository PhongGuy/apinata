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

// Masks `yaml`'s snapshot and checks every literal is gone, every kept text is still there and
// a second pass changes nothing.
fn masks(yaml: &str, literals: &[&str], kept: &[&str]) {
    let (_d, path) = staged(yaml);
    let r = RequestFile::load(&path).expect("loads");
    let mut snap = r.snapshot();
    snap.drop_url_passwords();
    snap.mask_credentials_by_name();
    let json = snap.to_json();
    for literal in literals {
        assert!(!json.contains(literal), "{literal} in {json}");
    }
    for kept in kept {
        assert!(json.contains(kept), "{kept} missing from {json}");
    }
    assert!(
        !snap.mask_credentials_by_name(),
        "a second pass changes nothing"
    );
    assert_eq!(snap.to_json(), json);
}

const STDIO_SPLIT: &str = r#"info:
  name: Local
  type: mcp
  seq: 1

mcp:
  transport: stdio
  command: npx
  args:
    - --header
    - "Authorization: Bearer lit-split-30"
    - -H
    - X-Api-Key
    - lit-split-31
    - --header
    - "Authorization:"
    - Bearer
    - lit-split-32
    - -H
    - Authorization
    - "Bearer lit-split-33"
    - --header
    - Authorization
    - Bearer
    - lit-split-34
    - --header
    - Accept
    - text/plain
    - --header
    - "Accept: text/html"
    - -H
    - Content-Type
    - application/json
    - --mode
    - basic
    - visible-35
"#;

#[test]
fn a_stdio_snapshot_hides_bearer_tokens_and_header_values_split_across_args() {
    masks(
        STDIO_SPLIT,
        &[
            "lit-split-30",
            "lit-split-31",
            "lit-split-32",
            "lit-split-33",
            "lit-split-34",
        ],
        &[
            "Authorization: Bearer [redacted]",
            "X-Api-Key",
            "Authorization:",
            "Bearer",
            "text/plain",
            "Accept: text/html",
            "Content-Type",
            "application/json",
            "basic",
            "visible-35",
        ],
    );
}

const STDIO_QUOTED: &str = r#"info:
  name: Local
  type: mcp
  seq: 1

mcp:
  transport: stdio
  command: "npx srv --header \"Authorization: Bearer lit-quote-40\" -H 'X-Api-Key: lit-quote-41' --api-key \"lit-quote-42\" -H \"Accept: text/plain\""
  args:
    - --header
    - "'X-Api-Key: lit-quote-43'"
    - "\"Authorization: Bearer lit-quote-44\""
    - "--token=\"lit-quote-45\""
    - "'Accept: text/plain'"
"#;

#[test]
fn a_stdio_snapshot_hides_quoted_header_and_flag_values() {
    masks(
        STDIO_QUOTED,
        &[
            "lit-quote-40",
            "lit-quote-41",
            "lit-quote-42",
            "lit-quote-43",
            "lit-quote-44",
            "lit-quote-45",
        ],
        &[
            r#"--header \"Authorization: Bearer [redacted]\""#,
            "-H 'X-Api-Key: [redacted]'",
            r#"--api-key \"[redacted]\""#,
            r#"-H \"Accept: text/plain\""#,
            "'X-Api-Key: [redacted]'",
            r#"\"Authorization: Bearer [redacted]\""#,
            r#"--token=\"[redacted]\""#,
            "'Accept: text/plain'",
        ],
    );
}

const STDIO_TABS: &str = "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"npx\\tsrv\\t--token\\tlit-tab-50\\t-H\\tX-Api-Key\\tlit-tab-51 --header\\tAuthorization:\\tBearer\\tlit-tab-52\\t--port\\t8080\\t-H\\tAccept\\ttext/plain\"\n";

#[test]
fn a_stdio_snapshot_hides_credentials_in_a_tab_separated_command() {
    masks(
        STDIO_TABS,
        &["lit-tab-50", "lit-tab-51", "lit-tab-52"],
        &[
            r"npx\tsrv\t--token\t[redacted]\t-H\tX-Api-Key\t[redacted] --header\tAuthorization:\tBearer\t[redacted]\t--port\t8080\t-H\tAccept\ttext/plain",
        ],
    );
}
