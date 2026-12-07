//! Resolving an MCP item to its connect target: URL, headers and auth as for an HTTP send,
//! the timeouts, the hidden values, and every refusal.

use crate::common::mcp::{McpItem, http_item, mcp_item};
use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, RequestKind, ResolveError, VarContext, prepare_mcp,
};
use std::time::Duration;

fn header<'a>(item: &'a apinata_core::McpTarget, name: &str) -> Option<&'a str> {
    item.request()
        .headers()
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn prepare(it: &McpItem) -> Result<apinata_core::McpTarget, ResolveError> {
    prepare_mcp(&it.file, &it.ctx, it.dir.path())
}

#[test]
fn url_headers_and_bearer_auth_resolve_with_variables() {
    let under = "  url: \"{{base}}/mcp\"\n  headers:\n    - name: X-Team\n      value: \"{{team}}\"\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n";
    let options = ContextOptions::new()
        .env_var("base", "http://127.0.0.1:9")
        .env_var("team", "core")
        .sensitive_env_var("token", "s3cr3t-t0ken-value");
    let it = mcp_item(ROOT, "http", under, "", options);
    let t = prepare(&it).expect("resolves");
    assert_eq!(t.url(), "http://127.0.0.1:9/mcp");
    assert_eq!(t.request().url(), "http://127.0.0.1:9/mcp");
    assert_eq!(header(&t, "x-team"), Some("core"));
    assert_eq!(
        header(&t, "authorization"),
        Some("Bearer s3cr3t-t0ken-value")
    );
    assert!(t.hidden_values().iter().any(|v| v == "s3cr3t-t0ken-value"));
}

#[test]
fn folder_headers_and_auth_are_inherited() {
    let folder = "info:\n  name: f\n  type: folder\nrequest:\n  headers:\n    - name: X-Folder\n      value: yes\n  auth:\n    type: basic\n    username: ann\n    password: s3cr3t-pa55word\n";
    let item = "info:\n  name: m\n  type: mcp\nmcp:\n  transport: http\n  url: http://127.0.0.1:9/mcp\n  auth: inherit\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", folder),
        ("f/m.yml", item),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let t = prepare_mcp(request(&c, "f/m.yml"), &ctx, dir.path()).expect("resolves");
    assert_eq!(header(&t, "x-folder"), Some("yes"));
    assert!(header(&t, "authorization").is_some_and(|v| v.starts_with("Basic ")));
    assert!(t.hidden_values().iter().any(|v| v == "s3cr3t-pa55word"));
}

#[test]
fn an_undefined_variable_is_an_error_not_a_literal() {
    let err = prepare(&http_item("http://{{nope}}/mcp", "", "")).expect_err("refused");
    assert!(
        matches!(&err, ResolveError::UndefinedVariable { name, .. } if name == "nope"),
        "{err:?}"
    );
    let under = "  headers:\n    - name: X-A\n      value: \"{{nope}}\"\n";
    let err = prepare(&http_item("http://127.0.0.1:9/mcp", under, "")).expect_err("refused");
    assert!(
        matches!(&err, ResolveError::UndefinedVariable { name, .. } if name == "nope"),
        "{err:?}"
    );
}

#[test]
fn timeouts_come_from_settings_and_zero_means_the_default() {
    let t = prepare(&http_item(
        "http://127.0.0.1:9/mcp",
        "",
        "settings:\n  timeout: 2500\n  callTimeout: 4000\n",
    ))
    .expect("resolves");
    assert_eq!(
        (t.connect_timeout(), t.call_timeout()),
        (Duration::from_millis(2500), Duration::from_millis(4000))
    );
    let t = prepare(&http_item(
        "http://127.0.0.1:9/mcp",
        "",
        "settings:\n  timeout: 0\n  callTimeout: 0\n",
    ))
    .expect("resolves");
    assert_eq!(
        (t.connect_timeout(), t.call_timeout()),
        (Duration::from_secs(10), Duration::from_secs(30))
    );
}

#[test]
fn the_shown_url_drops_userinfo() {
    let t = prepare(&http_item(
        "http://ann:s3cr3t-pa55word@127.0.0.1:9/mcp",
        "",
        "",
    ))
    .expect("resolves");
    assert!(!t.url().contains("s3cr3t-pa55word"), "{}", t.url());
    assert!(!t.url().contains("ann@"), "{}", t.url());
}

#[test]
fn stdio_a_missing_transport_and_other_kinds_are_refused() {
    let it = mcp_item(
        ROOT,
        "stdio",
        "  command: node\n",
        "",
        ContextOptions::new(),
    );
    let err = prepare(&it).expect_err("refused");
    assert_eq!(err, ResolveError::McpStdioUnsupported);
    assert_eq!(err.to_string(), "stdio MCP servers are not supported yet");

    let it = mcp_item(ROOT, "carrier-pigeon", "", "", ContextOptions::new());
    assert_eq!(
        prepare(&it).expect_err("refused"),
        ResolveError::McpNoTransport
    );

    let http = "info:\n  name: h\n  type: http\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("h.yml", http)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let err = prepare_mcp(request(&c, "h.yml"), &ctx, dir.path()).expect_err("refused");
    assert_eq!(
        err,
        ResolveError::NotMcp {
            kind: RequestKind::Http
        }
    );
    assert_eq!(
        err.to_string(),
        "HTTP requests cannot be opened as MCP sessions"
    );
}

#[test]
fn a_per_hop_auth_mode_and_a_non_http_scheme_are_refused() {
    let under = "  auth:\n    type: digest\n    username: u\n    password: p\n";
    let err = prepare(&http_item("http://127.0.0.1:9/mcp", under, "")).expect_err("refused");
    assert_eq!(
        err,
        ResolveError::UnsupportedAuth {
            kind: "digest".to_owned()
        }
    );
    let err = prepare(&http_item("ws://127.0.0.1:9/mcp", "", "")).expect_err("refused");
    assert!(matches!(err, ResolveError::InvalidUrl { .. }), "{err:?}");
}

#[test]
fn a_non_http_scheme_error_hides_a_sensitive_value_in_the_path_and_query() {
    let options = ContextOptions::new().sensitive_env_var("secret", "q5ecr3t-in-query");
    let it = mcp_item(
        ROOT,
        "http",
        "  url: \"ws://127.0.0.1:9/{{secret}}/mcp?t={{secret}}\"\n",
        "",
        options,
    );
    let err = prepare(&it).expect_err("refused");
    assert!(matches!(err, ResolveError::InvalidUrl { .. }), "{err:?}");
    assert!(!err.to_string().contains("q5ecr3t-in-query"), "{err}");
    assert!(!format!("{err:?}").contains("q5ecr3t-in-query"), "{err:?}");
}
