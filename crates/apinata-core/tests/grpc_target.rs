//! A gRPC item resolves to its call target: the scheme rule, the host match, the path prefix,
//! the method and the refusals that name what is not supported.

use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, GrpcMethodType, GrpcTarget, RequestKind, ResolveError, VarContext,
    prepare_grpc, prepare_grpc_connection,
};
use tempfile::TempDir;

/// A collection rooted at `root` holding the gRPC item `g.yml` with this url and method
/// (`under` sits under `grpc:` after them, `top` after the block), opened with `options`.
pub fn open(
    root: &str,
    url: &str,
    method: &str,
    under: &str,
    top: &str,
    options: ContextOptions,
) -> (TempDir, Collection, VarContext) {
    // Single-quoted so a backslash (a named pipe) reaches the item as written.
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let item = format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: {}\n  method: {}\n{under}{top}",
        quote(url),
        quote(method)
    );
    let dir = write_tree(&[("opencollection.yml", root), ("g.yml", &item)]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    (dir, c, ctx)
}

/// `g.yml` calling `/pkg.Svc/Call` at `url`, with `under` beneath the url and method.
pub fn call(url: &str, under: &str) -> Result<GrpcTarget, ResolveError> {
    let (_dir, c, ctx) = open(ROOT, url, "/pkg.Svc/Call", under, "", ContextOptions::new());
    prepare_grpc(request(&c, "g.yml"), &ctx)
}

fn endpoint(url: &str) -> (String, bool) {
    let t = call(url, "").unwrap_or_else(|e| panic!("{url}: {e}"));
    (t.origin().to_owned(), t.uses_tls())
}

#[test]
fn schemes_map_to_plaintext_or_tls() {
    let at = |o: &str, tls: bool| (o.to_owned(), tls);
    assert_eq!(
        endpoint("grpc://127.0.0.1:50051"),
        at("http://127.0.0.1:50051", false)
    );
    assert_eq!(
        endpoint("grpcs://api.example.com"),
        at("https://api.example.com", true)
    );
    assert_eq!(
        endpoint("http://rpc.test:8080"),
        at("http://rpc.test:8080", false)
    );
    assert_eq!(endpoint("https://rpc.test"), at("https://rpc.test", true));
    let t = call("grpcs://api.example.com:8443/x", "").expect("resolves");
    assert!(
        t.url().starts_with("grpcs://api.example.com:8443"),
        "{}",
        t.url()
    );
}

#[test]
fn the_shown_url_drops_a_lone_root_slash_but_keeps_a_path() {
    let shown = |url: &str| call(url, "").expect("resolves").url().to_owned();
    assert_eq!(shown("grpc://127.0.0.1:50051"), "grpc://127.0.0.1:50051");
    assert_eq!(shown("grpc://127.0.0.1:50051/"), "grpc://127.0.0.1:50051");
    assert_eq!(shown("grpcs://api.example.com"), "grpcs://api.example.com");
    assert_eq!(shown("localhost:50051"), "grpc://localhost:50051");
    assert_eq!(
        shown("grpcs://api.example.com:8443/x"),
        "grpcs://api.example.com:8443/x"
    );
}

#[test]
fn a_bare_host_is_plaintext_only_for_exactly_localhost_or_127_0_0_1() {
    for url in [
        "localhost:50051",
        "LocalHost:50051",
        "127.0.0.1:50051",
        "localhost",
    ] {
        assert!(!endpoint(url).1, "{url} should be plaintext");
    }
    for url in [
        "localhost.example.com:50051",
        "127.0.0.1.nip.io:50051",
        "mylocalhost:1",
        "api.example.com",
        "[::1]:50051",
        "evil.test\\@localhost:1",
        "evil.test\\@127.0.0.1:1",
    ] {
        assert!(endpoint(url).1, "{url} should use TLS");
    }
    let t = call("localhost:50051", "").expect("resolves");
    assert!(t.url().starts_with("grpc://localhost:50051"), "{}", t.url());
}

#[test]
fn local_sockets_and_other_schemes_are_refused_by_name() {
    for url in [
        "unix:/tmp/grpc.sock",
        "unix:///tmp/grpc.sock",
        "UNIX:/x",
        "\\\\.\\pipe\\grpc",
        "//./pipe/grpc",
    ] {
        let e = call(url, "").expect_err(url);
        assert_eq!(e, ResolveError::GrpcLocalSocket, "{url}");
        assert_eq!(
            e.to_string(),
            "unix socket and named pipe addresses aren't supported on gRPC requests yet"
        );
    }
    for url in [
        "ftp://x.test/",
        "ws://x.test/",
        "grpc://x.test/a?b=1",
        "grpc://x.test/a#f",
    ] {
        let e = call(url, "").expect_err(url);
        assert!(matches!(e, ResolveError::InvalidUrl { .. }), "{url}: {e:?}");
    }
}

#[test]
fn the_url_path_is_a_prefix_of_the_method_path() {
    let path = |url: &str| call(url, "").expect(url).path().to_owned();
    assert_eq!(path("grpc://h.test:1"), "/pkg.Svc/Call");
    assert_eq!(path("grpc://h.test:1/"), "/pkg.Svc/Call");
    assert_eq!(path("grpc://h.test:1/api/v1"), "/api/v1/pkg.Svc/Call");
    assert_eq!(path("grpc://h.test:1/api/v1/"), "/api/v1/pkg.Svc/Call");
}

#[test]
fn the_method_is_required_and_must_name_a_service_and_a_method() {
    let with = |method: &str| {
        let (_d, c, ctx) = open(
            ROOT,
            "grpc://h.test:1",
            method,
            "",
            "",
            ContextOptions::new(),
        );
        prepare_grpc(request(&c, "g.yml"), &ctx)
    };
    let e = with("").expect_err("no method");
    assert_eq!(
        (e.clone(), e.to_string()),
        (
            ResolveError::GrpcNoMethod,
            "the gRPC request has no method".to_owned()
        )
    );
    for bad in ["pkg.Svc", "/pkg.Svc/", "//Call", "/a/b/c"] {
        let e = with(bad).expect_err(bad);
        assert!(
            matches!(&e, ResolveError::GrpcInvalidMethod { method } if method == bad),
            "{bad}: {e:?}"
        );
    }
    assert_eq!(
        with("pkg.Svc").expect_err("bad").to_string(),
        "`pkg.Svc` is not a gRPC method; it reads /package.Service/Method"
    );
    assert_eq!(
        with("pkg.Svc/Call").expect("no leading slash").path(),
        "/pkg.Svc/Call"
    );
    // Never interpolated: `{{svc}}` is kept as written and is a valid service segment.
    assert_eq!(
        with("/{{svc}}/Call").expect("kept as written").path(),
        "/{{svc}}/Call"
    );
}

#[test]
fn the_method_type_is_carried() {
    let t = call("grpc://h.test:1", "  methodType: bidi-streaming\n").expect("resolves");
    assert_eq!(t.method_type(), Some(GrpcMethodType::BidiStreaming));
    assert_eq!(
        call("grpc://h.test:1", "").expect("resolves").method_type(),
        None
    );
}

#[test]
fn variables_resolve_and_an_unresolved_one_is_an_error() {
    let options = ContextOptions::new()
        .env_var("host", "127.0.0.1:9")
        .sensitive_env_var("pfx", "s3cr3t-prefix");
    let (_d, c, ctx) = open(ROOT, "{{host}}/{{pfx}}", "/pkg.Svc/Call", "", "", options);
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(t.origin(), "http://127.0.0.1:9");
    assert_eq!(t.path(), "/s3cr3t-prefix/pkg.Svc/Call");
    assert!(!t.url().contains("s3cr3t-prefix"), "{}", t.url());
    let e = call("grpc://{{nowhere}}:1", "").expect_err("unresolved");
    assert!(
        matches!(&e, ResolveError::UndefinedVariable { name, .. } if name == "nowhere"),
        "{e:?}"
    );
    assert_eq!(call("", "").expect_err("empty"), ResolveError::EmptyUrl);
}

#[test]
fn other_kinds_are_refused() {
    let http = "info:\n  name: h\n  type: http\nhttp:\n  method: GET\n  url: http://x.test/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("h.yml", http)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let e = prepare_grpc(request(&c, "h.yml"), &ctx).expect_err("refused");
    assert_eq!(
        e,
        ResolveError::NotGrpc {
            kind: RequestKind::Http
        }
    );
    assert_eq!(
        e.to_string(),
        "HTTP requests cannot be called as gRPC requests"
    );
}

#[test]
fn a_refused_scheme_never_shows_a_sensitive_value() {
    let options = ContextOptions::new().sensitive_env_var("pfx", "s3cr3t-prefix");
    let (_d, c, ctx) = open(
        ROOT,
        "ftp://x.test/{{pfx}}",
        "/pkg.Svc/Call",
        "",
        "",
        options,
    );
    let e = prepare_grpc(request(&c, "g.yml"), &ctx).expect_err("refused");
    assert!(matches!(e, ResolveError::InvalidUrl { .. }), "{e:?}");
    assert!(!e.to_string().contains("s3cr3t-prefix"), "{e}");
}

#[test]
fn a_padded_method_is_read_without_its_padding() {
    let with = |method: &str| {
        let (_d, c, ctx) = open(
            ROOT,
            "grpc://h.test:1",
            method,
            "",
            "",
            ContextOptions::new(),
        );
        prepare_grpc(request(&c, "g.yml"), &ctx)
    };
    assert_eq!(
        with(" /pkg.Svc/Call ").expect("trimmed").path(),
        "/pkg.Svc/Call"
    );
}

#[test]
fn a_connection_target_needs_no_method() {
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://127.0.0.1:50051/api",
        "",
        "",
        "",
        ContextOptions::new(),
    );
    let file = request(&c, "g.yml");
    assert!(matches!(
        prepare_grpc(file, &ctx),
        Err(ResolveError::GrpcNoMethod)
    ));
    let t = prepare_grpc_connection(file, &ctx).expect("connection");
    assert_eq!(t.origin(), "http://127.0.0.1:50051");
    assert!(!t.uses_tls());
    assert!(!t.has_method());
}

#[test]
fn a_connection_target_path_is_the_address_prefix_alone() {
    for (url, prefix) in [
        ("grpc://127.0.0.1:50051/api/v1", "/api/v1"),
        ("grpc://127.0.0.1:50051", ""),
    ] {
        let (_d, c, ctx) = open(ROOT, url, "/pkg.Svc/Call", "", "", ContextOptions::new());
        let t = prepare_grpc_connection(request(&c, "g.yml"), &ctx).expect(url);
        assert_eq!(t.path(), prefix, "{url}");
    }
}

#[test]
fn a_connection_target_ignores_the_method_whatever_it_says() {
    let metadata = "  metadata:\n    - name: x-trace\n      value: abc\n";
    for method in ["/pkg.Svc/Call", "not-a-method"] {
        let (_d, c, ctx) = open(
            ROOT,
            "grpcs://api.example.com",
            method,
            metadata,
            "",
            ContextOptions::new(),
        );
        let t = prepare_grpc_connection(request(&c, "g.yml"), &ctx).expect(method);
        assert_eq!(t.origin(), "https://api.example.com", "{method}");
        assert!(t.uses_tls(), "{method}");
        assert!(!t.has_method(), "{method}");
        assert!(t.metadata().iter().any(|m| m.name == "x-trace"), "{method}");
    }
    assert!(call("grpc://127.0.0.1:1", "").expect("call").has_method());
}

#[test]
fn an_unresolved_variable_in_the_connection_is_undefined_variable() {
    let (_d, c, ctx) = open(ROOT, "grpc://{{host}}:1", "", "", "", ContextOptions::new());
    let e = prepare_grpc_connection(request(&c, "g.yml"), &ctx).unwrap_err();
    assert!(
        matches!(&e, ResolveError::UndefinedVariable { name, .. } if name == "host"),
        "{e:?}"
    );
}
