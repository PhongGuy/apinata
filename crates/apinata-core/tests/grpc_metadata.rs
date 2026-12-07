//! A gRPC call's metadata: inherited like headers, names lowercased, `-bin` values decoded,
//! reserved names refused on the item and left out when inherited, secrets never shown.

use crate::common::{ROOT, request};
use crate::grpc_target::{call, open};
use apinata_core::{ContextOptions, GrpcMetadataValue, GrpcTarget, ResolveError, prepare_grpc};

fn value<'a>(t: &'a GrpcTarget, name: &str) -> Option<&'a GrpcMetadataValue> {
    t.metadata()
        .iter()
        .find(|m| m.name == name)
        .map(|m| &m.value)
}

fn text(v: &str) -> GrpcMetadataValue {
    GrpcMetadataValue::Text(v.to_owned())
}

fn row(name: &str, value: &str) -> String {
    format!("    - name: \"{name}\"\n      value: \"{value}\"\n")
}

#[test]
fn metadata_is_inherited_resolved_and_lowercased() {
    let root = format!("{ROOT}request:\n  headers:\n    - name: X-Team\n      value: core\n");
    let under = format!(
        "  metadata:\n{}    - name: x-off\n      value: \"1\"\n      disabled: true\n",
        row("X-Who", "{{who}}")
    );
    let (_d, c, ctx) = open(
        &root,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        &under,
        "",
        ContextOptions::new().env_var("who", "me"),
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(value(&t, "x-team"), Some(&text("core")));
    assert_eq!(value(&t, "x-who"), Some(&text("me")));
    assert_eq!(value(&t, "x-off"), None, "a disabled row is not sent");
    assert!(
        t.metadata()
            .iter()
            .all(|m| m.name == m.name.to_ascii_lowercase())
    );
    assert!(t.left_out().is_empty());
}

#[test]
fn bin_values_are_base64_decoded_with_or_without_padding() {
    let under = format!(
        "  metadata:\n{}{}",
        row("trace-bin", "AAEC"),
        row("Raw-Bin", "AAECAw")
    );
    let t = call("grpc://h.test:1", &under).expect("resolves");
    assert_eq!(
        value(&t, "trace-bin"),
        Some(&GrpcMetadataValue::Binary(vec![0, 1, 2]))
    );
    assert_eq!(
        value(&t, "raw-bin"),
        Some(&GrpcMetadataValue::Binary(vec![0, 1, 2, 3]))
    );
    let e = call(
        "grpc://h.test:1",
        &format!("  metadata:\n{}", row("trace-bin", "not base64!")),
    )
    .expect_err("refused");
    assert_eq!(
        e,
        ResolveError::GrpcBinaryMetadata {
            name: "trace-bin".into()
        }
    );
    assert_eq!(
        e.to_string(),
        "`trace-bin` ends in -bin, so its value must be base64"
    );
}

#[test]
fn reserved_names_on_the_item_are_refused() {
    for name in [
        "content-type",
        "Content-Type",
        "te",
        "grpc-timeout",
        "grpc-encoding",
        ":authority",
    ] {
        let e = call(
            "grpc://h.test:1",
            &format!("  metadata:\n{}", row(name, "x")),
        )
        .expect_err(name);
        let lower = name.to_ascii_lowercase();
        assert_eq!(
            e,
            ResolveError::GrpcReservedMetadata {
                name: lower.clone()
            },
            "{name}"
        );
        assert_eq!(
            e.to_string(),
            format!("`{lower}` is reserved and cannot be set as gRPC metadata")
        );
    }
    let ok = call(
        "grpc://h.test:1",
        &format!(
            "  metadata:\n{}{}",
            row("x-grpc-trace", "1"),
            row("tee", "2")
        ),
    );
    assert!(ok.is_ok(), "{ok:?}");
}

#[test]
fn a_reserved_name_reached_through_a_variable_is_refused_on_the_item() {
    let under = format!("  metadata:\n{}", row("{{n}}", "x"));
    let options = ContextOptions::new().env_var("n", "Content-Type");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        &under,
        "",
        options,
    );
    let e = prepare_grpc(request(&c, "g.yml"), &ctx).expect_err("refused");
    assert_eq!(
        e,
        ResolveError::GrpcReservedMetadata {
            name: "content-type".into()
        }
    );
}

#[test]
fn an_inherited_reserved_header_is_left_out() {
    let root = format!(
        "{ROOT}request:\n  headers:\n    - name: Content-Type\n      value: application/json\n    - name: X-Team\n      value: core\n"
    );
    let (_d, c, ctx) = open(
        &root,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        "",
        "",
        ContextOptions::new(),
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(t.left_out(), ["content-type"]);
    assert_eq!(value(&t, "content-type"), None);
    assert_eq!(value(&t, "x-team"), Some(&text("core")));
}

#[test]
fn shown_metadata_hides_credentials_and_secrets() {
    let under = format!(
        "  metadata:\n{}{}{}",
        row("Authorization", "Bearer lit-bearer-1"),
        row("x-secret", "{{pw}}"),
        row("x-trace", "abc")
    );
    let options = ContextOptions::new().sensitive_env_var("pw", "s3cr3t-value");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        &under,
        "",
        options,
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(
        value(&t, "x-secret"),
        Some(&text("s3cr3t-value")),
        "sent as resolved"
    );
    let shown = t.shown_metadata();
    let get = |n: &str| shown.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    assert_eq!(get("authorization").as_deref(), Some("[redacted]"));
    assert!(
        !get("x-secret").unwrap().contains("s3cr3t-value"),
        "{shown:?}"
    );
    assert_eq!(get("x-trace").as_deref(), Some("abc"));
}

#[test]
fn debug_output_never_shows_a_credential_or_a_secret() {
    let under = format!(
        "  metadata:\n{}{}  auth:\n    type: bearer\n    token: b34rer-t0ken\n",
        row("x-secret", "{{pw}}"),
        row("x-key-bin", "{{bin}}")
    );
    let options = ContextOptions::new()
        .sensitive_env_var("pw", "s3cr3t-value")
        .sensitive_env_var("bin", "c2VjcmV0LWJ5dGVz");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        &under,
        "",
        options,
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    let shown = format!("{t:?} {:?}", t.metadata());
    for secret in [
        "b34rer-t0ken",
        "s3cr3t-value",
        "c2VjcmV0LWJ5dGVz",
        "secret-bytes",
    ] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
    assert!(shown.contains("x-secret"), "{shown}");
}

#[test]
fn debug_output_hides_an_origin_or_path_a_secret_reached() {
    for (url, secret) in [
        ("grpc://{{host}}:1", "s3cr3t-host.test"),
        ("grpc://h.test:1/{{host}}", "s3cr3t-host.test"),
    ] {
        let options = ContextOptions::new().sensitive_env_var("host", "s3cr3t-host.test");
        let (_d, c, ctx) = open(ROOT, url, "/pkg.Svc/Call", "", "", options);
        let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
        let shown = format!("{t:?}");
        assert!(!shown.contains(secret), "{url}: {shown}");
    }
}

#[test]
fn http2_connection_headers_are_reserved_on_the_item() {
    for name in [
        "connection",
        "Keep-Alive",
        "proxy-connection",
        "transfer-encoding",
        "upgrade",
    ] {
        let e = call(
            "grpc://h.test:1",
            &format!("  metadata:\n{}", row(name, "x")),
        )
        .expect_err(name);
        assert_eq!(
            e,
            ResolveError::GrpcReservedMetadata {
                name: name.to_ascii_lowercase()
            }
        );
    }
}

#[test]
fn an_inherited_connection_header_is_left_out() {
    let root =
        format!("{ROOT}request:\n  headers:\n    - name: Connection\n      value: keep-alive\n");
    let (_d, c, ctx) = open(
        &root,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        "",
        "",
        ContextOptions::new(),
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(t.left_out(), ["connection"]);
    assert_eq!(value(&t, "connection"), None);
}

#[test]
fn a_bin_value_from_a_sensitive_variable_never_shows() {
    // "secret-value" padded, and "secret-value!" written without its padding.
    for secret in ["c2VjcmV0LXZhbHVl", "c2VjcmV0LXZhbHVlIQ"] {
        let options = ContextOptions::new().sensitive_env_var("k", secret);
        let under = format!("  metadata:\n{}", row("x-key-bin", "{{k}}"));
        let (_d, c, ctx) = open(
            ROOT,
            "grpc://h.test:1",
            "/pkg.Svc/Call",
            &under,
            "",
            options,
        );
        let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
        let shown = t.shown_metadata();
        let (_, v) = shown.iter().find(|(n, _)| n == "x-key-bin").expect("shown");
        assert!(!v.contains(secret), "{secret}: {v}");
        assert!(v.contains("[redacted]"), "{secret}: {v}");
    }
}
