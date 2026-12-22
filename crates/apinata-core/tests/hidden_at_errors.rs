//! A send that fails before anything goes out names the hidden character that broke it: at the
//! JSON parser's position, or before the path of a URL that does not parse. A character that
//! came from a secret is never named.

use crate::common::grpc_server::grpc_server;
use crate::common::mcp::mcp_item;
use crate::common::{ROOT, at, bounded, request, setup, write_tree};
use crate::grpc_call::{echo, plain};
use crate::grpc_target::open;
use crate::socketio_target::sio_item;
use apinata_core::{
    Collection, ContextOptions, EmitSource, GrpcError, GrpcEventKind, ResolveError, VarContext,
    grpc_message, mcp_call, mcp_call_text, prepare_grpc, prepare_sio, resolve, sio_emit,
};

const ZW: char = '\u{200b}';

/// What the error names, as plain values.
fn named(e: &ResolveError) -> Option<(char, usize, usize)> {
    match e {
        ResolveError::GrpcMessageJson { hidden, .. } | ResolveError::McpArgsJson { hidden, .. } => {
            hidden.map(|h| (h.code_point, h.line, h.column))
        }
        other => panic!("{other:?}"),
    }
}

/// Three saved messages: a zero-width space written in the file, one from a variable, and
/// one from a secret.
const GRPC: &str = "  message:\n    - title: written\n      message: '{\"text\":\u{200b}1}'\n    - title: filled\n      message: '{\"text\":{{gap}}1}'\n    - title: secret\n      message: '{\"text\":{{pw}}1}'\n";

fn grpc_options() -> ContextOptions {
    ContextOptions::new()
        .env_var("gap", "\u{200b}")
        .sensitive_env_var("pw", "\u{200b}")
}

#[test]
fn a_grpc_message_names_the_character_the_parser_stopped_at() {
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://127.0.0.1:1",
        "/pkg.Svc/Call",
        GRPC,
        "",
        grpc_options(),
    );
    let r = request(&c, "g.yml");
    for (index, title) in [(0, "written"), (1, "filled")] {
        let e = grpc_message(r, &ctx, index).expect_err("not JSON");
        assert_eq!(named(&e), Some((ZW, 1, 9)), "{title}");
        assert_eq!(
            e.to_string(),
            format!(
                "message `{title}` is not valid JSON: hidden character U+200B at line 1 column 9"
            )
        );
    }
    let e = grpc_message(r, &ctx, 2).expect_err("not JSON");
    assert_eq!(named(&e), None);
    assert_eq!(e.to_string(), "message `secret` is not valid JSON");
}

#[tokio::test]
async fn a_grpc_session_says_it_in_the_error_and_its_event() {
    let server = grpc_server().await;
    let (_dir, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Bidi",
        GRPC,
        "",
        grpc_options(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain().call_grpc(&target, echo()).await.expect("opens");
    let saved = "message `written` is not valid JSON: hidden character U+200B at line 1 column 9";
    let typed = "message `typed` is not valid JSON: non-ASCII space U+00A0 at line 2 column 1";
    let err = bounded(s.send_saved(0, &ctx)).await.expect_err("refused");
    let GrpcError::Resolve(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.to_string(), saved);
    let err = bounded(s.send_text("{\n\u{a0}\"text\": \"a\"}".to_owned(), &ctx))
        .await
        .expect_err("refused");
    let GrpcError::Resolve(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(named(&e), Some(('\u{a0}', 2, 1)));
    assert_eq!(e.to_string(), typed);
    let events = s.events_since(0).events;
    let said: Vec<&str> = (events.iter())
        .filter(|e| e.kind == GrpcEventKind::Error)
        .map(|e| e.data.as_str())
        .collect();
    assert_eq!(said, [saved, typed]);
}

#[test]
fn mcp_arguments_name_the_character_saved_or_typed() {
    let under = "  url: \"http://127.0.0.1:1/mcp\"\n  calls:\n    - title: written\n      tool: hello\n      arguments: '{\"a\":\u{200b}1}'\n    - title: secret\n      tool: hello\n      arguments: '{\"a\":{{pw}}1}'\n";
    let options = ContextOptions::new().sensitive_env_var("pw", "\u{200b}");
    let item = mcp_item(ROOT, "http", under, "", options);
    let e = mcp_call(&item.file, &item.ctx, 0).expect_err("not JSON");
    assert_eq!(named(&e), Some((ZW, 1, 6)));
    assert_eq!(
        e.to_string(),
        "the arguments of call `written` are not valid JSON: hidden character U+200B at line 1 \
         column 6"
    );
    let e = mcp_call(&item.file, &item.ctx, 1).expect_err("not JSON");
    assert_eq!(named(&e), None);
    assert_eq!(
        e.to_string(),
        "the arguments of call `secret` are not valid JSON"
    );
    let e = mcp_call_text(&item.file, &item.ctx, "hello", "{\"a\":\u{a0}1}").expect_err("typed");
    assert_eq!(named(&e), Some(('\u{a0}', 1, 6)));
    assert_eq!(
        e.to_string(),
        "the arguments of call `hello` are not valid JSON: non-ASCII space U+00A0 at line 1 \
         column 6"
    );
    // A secret that fills the typed text covers the character as well.
    let e = mcp_call_text(&item.file, &item.ctx, "hello", "{\"a\":{{pw}}1}").expect_err("typed");
    assert_eq!(named(&e), None);
}

fn gql(variables: &str) -> String {
    format!(
        "info:\n  name: g\n  type: graphql\ngraphql:\n  url: http://127.0.0.1:1/graphql\n  body:\n    query: \"{{ me }}\"\n    variables: '{variables}'\n"
    )
}

#[test]
fn graphql_variables_end_the_parsers_message_with_the_character() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("written.yml", &gql("{\"a\":\u{200b}1}")),
        ("secret.yml", &gql("{\"a\":{{pw}}1}")),
        ("plain.yml", &gql("{\"a\":}")),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let options = ContextOptions::new().sensitive_env_var("pw", "\u{200b}");
    let ctx = VarContext::new(&c, options).expect("context");
    let said = |rel: &str| {
        resolve(request(&c, rel), &ctx)
            .expect_err("bad")
            .to_string()
    };
    assert_eq!(
        said("written.yml"),
        "Failed to parse GraphQL variables: expected value at line 1 column 6, which is hidden \
         character U+200B"
    );
    assert_eq!(
        said("secret.yml"),
        "Failed to parse GraphQL variables: expected value at line 1 column 6"
    );
    assert_eq!(
        said("plain.yml"),
        "Failed to parse GraphQL variables: expected value at line 1 column 6"
    );
}

#[test]
fn socketio_connect_auth_and_emit_args_end_with_the_character() {
    let auth = |text: &str, options: ContextOptions| {
        let body = format!("  connectAuth: '{text}'\n");
        let it = sio_item("http://127.0.0.1:1", &body, "", options);
        prepare_sio(&it.file, &it.ctx)
            .expect_err("refused")
            .to_string()
    };
    assert_eq!(
        auth("{\"a\":\u{200b}1}", ContextOptions::new()),
        "connectAuth must be a JSON object: it is not JSON: expected value at line 1 column 6, \
         which is hidden character U+200B"
    );
    let secret = ContextOptions::new().sensitive_env_var("pw", "\u{200b}");
    assert_eq!(
        auth("{\"a\":{{pw}}1}", secret.clone()),
        "connectAuth must be a JSON object: it is not JSON: expected value at line 1 column 6"
    );

    // `tail` and `lead` each lose a space to the trim, and what is left still hides.
    let secret = secret
        .sensitive_env_var("tail", "\u{200b} ")
        .sensitive_env_var("lead", " \u{200b}");
    let it = sio_item("http://127.0.0.1:1", "", "", secret);
    let emit = |args: &str| {
        let source = EmitSource::AdHoc {
            event: "e".to_owned(),
            args: args.to_owned(),
            ack: false,
        };
        sio_emit(&it.file, &it.ctx, &source)
            .expect_err("refused")
            .to_string()
    };
    // The args are trimmed before they are parsed, so the column counts from the bracket.
    assert_eq!(
        emit("  [1\u{200b}]"),
        "cannot emit \"e\": the args are not JSON: expected `,` or `]` at line 1 column 3, which \
         is hidden character U+200B"
    );
    assert_eq!(
        emit("[1{{pw}}]"),
        "cannot emit \"e\": the args are not JSON: expected `,` or `]` at line 1 column 3"
    );
    assert_eq!(
        emit("[1]{{tail}}"),
        "cannot emit \"e\": the args are not JSON: trailing characters at line 1 column 4"
    );
    assert_eq!(
        emit("{{lead}}[1]"),
        "cannot emit \"e\": the args are not JSON: expected value at line 1 column 1"
    );
    // A control character in a string is the parser's to name, in its own words.
    assert_eq!(
        emit("[\"a\tb\"]"),
        "cannot emit \"e\": the args are not JSON: control character (\\u0000-\\u001F) found \
         while parsing a string at line 1 column 4"
    );
}

fn http(url: &str, top: &str) -> String {
    format!("info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{url}\"\n{top}")
}

/// The text of the invalid-URL error `url` resolves to.
fn url_error(url: &str, top: &str, options: ContextOptions) -> String {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &http(url, top))]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, options).expect("context");
    match resolve(request(&c, "r.yml"), &ctx) {
        Err(e @ ResolveError::InvalidUrl { .. }) => e.to_string(),
        other => panic!("{url:?}: expected InvalidUrl, got {other:?}"),
    }
}

#[test]
fn an_invalid_url_names_a_hidden_character_before_its_path() {
    let plain = ContextOptions::new;
    assert_eq!(
        url_error("http://exa\u{202e}mple.test/a", "", plain()),
        "`http://exa\u{202e}mple.test/a` is not a valid URL (hidden character U+202E before its \
         path)"
    );
    assert_eq!(
        url_error("http://exa\u{a0}mple.test/a", "", plain()),
        "`http://exa\u{a0}mple.test/a` is not a valid URL (non-ASCII space U+00A0 before its path)"
    );
    assert_eq!(
        url_error("http://x.test:80\u{200b}/a", "", plain()),
        "`http://x.test:80\u{200b}/a` is not a valid URL (hidden character U+200B before its path)"
    );
    // Only in the userinfo, which is shown redacted and is not why the URL fails.
    assert_eq!(
        url_error("http://us\u{202e}er:pw@exa mple.test/", "", plain()),
        "`http://<redacted>@exa mple.test/` is not a valid URL"
    );
    assert_eq!(
        url_error("http://exa mple.test/", "", plain()),
        "`http://exa mple.test/` is not a valid URL"
    );
}

#[test]
fn a_host_from_a_variable_is_named_and_one_from_a_secret_is_not() {
    let value = "exa\u{202e}mple.test";
    assert_eq!(
        url_error(
            "http://{{host}}/a",
            "",
            ContextOptions::new().env_var("host", value)
        ),
        "`http://exa\u{202e}mple.test/a` is not a valid URL (hidden character U+202E before its \
         path)"
    );
    assert_eq!(
        url_error(
            "http://{{host}}/a",
            "",
            ContextOptions::new().sensitive_env_var("host", value)
        ),
        "`http://{{host}}/a` is not a valid URL"
    );
}

#[test]
fn an_encoded_url_keeps_its_host_as_written_and_so_keeps_the_note() {
    let said = url_error(
        "http://exa\u{202e}mple.test/a",
        "settings:\n  encodeUrl: true\n",
        ContextOptions::new(),
    );
    assert_eq!(
        said,
        "`http://exa\u{202e}mple.test/a` is not a valid URL (hidden character U+202E before its \
         path)"
    );
}

#[test]
fn a_hidden_character_the_parser_drops_is_no_error() {
    // U+200B in a host is removed by the parser, so the request resolves and the sent
    // request's own warning reports it.
    let (_d, c, ctx) = setup(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &http("http://exa\u{200b}mple.test/a", "")),
    ]);
    let r = at(&c, &ctx, "r.yml").expect("resolves");
    assert_eq!(r.url(), "http://example.test/a");
    assert!(!r.warnings().is_empty(), "{:?}", r.warnings());
}
