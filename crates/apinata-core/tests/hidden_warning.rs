//! A hidden character in the resolved URL or a header is warned about, named by place, code
//! point and variable, never by value, and the request is sent as written.

use crate::common;
use crate::script_support;

use apinata_core::{
    Collection, ContextOptions, ExecOptions, HiddenPlace, ResolvedRequest, RunOptions, VarContext,
    Warning,
};
use common::{ROOT, at, write_tree};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One GET to `url` with `headers`, resolved over environment `vars` and sensitive overrides.
fn tree(url: &str, headers: &[(&str, &str)], vars: &[(&str, &str)]) -> tempfile::TempDir {
    let env = "name: dev\nvariables:\n".to_owned()
        + &vars
            .iter()
            .map(|(k, v)| format!("  - name: {k}\n    value: \"{v}\"\n"))
            .collect::<String>();
    let mut request =
        format!("info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{url}\"\n");
    if !headers.is_empty() {
        request.push_str("  headers:\n");
    }
    for (name, value) in headers {
        request.push_str(&format!(
            "    - name: \"{name}\"\n      value: \"{value}\"\n"
        ));
    }
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &env),
        ("r.yml", &request),
    ])
}

fn resolved(
    url: &str,
    headers: &[(&str, &str)],
    vars: &[(&str, &str)],
    sensitive: &[(&str, &str)],
) -> ResolvedRequest {
    resolved_tree(tree(url, headers, vars), sensitive)
}

/// As `resolved`, for a GET to `url` whose params table is `params` (name, value, type).
fn resolved_params(
    url: &str,
    params: &[(&str, &str, &str)],
    vars: &[(&str, &str)],
    sensitive: &[(&str, &str)],
) -> ResolvedRequest {
    let dir = tree(url, &[], vars);
    let mut request = std::fs::read_to_string(dir.path().join("r.yml")).expect("reads");
    request.push_str("  params:\n");
    for (name, value, kind) in params {
        request.push_str(&format!(
            "    - name: {name}\n      value: \"{value}\"\n      type: {kind}\n"
        ));
    }
    std::fs::write(dir.path().join("r.yml"), request).expect("writes");
    resolved_tree(dir, sensitive)
}

fn resolved_tree(dir: tempfile::TempDir, sensitive: &[(&str, &str)]) -> ResolvedRequest {
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let mut opts = ContextOptions::new().env("dev");
    for (k, v) in sensitive {
        opts = opts.sensitive_env_var(*k, *v);
    }
    let ctx = VarContext::new(&c, opts).expect("context");
    at(&c, &ctx, "r.yml").expect("resolves")
}

/// The hidden-character warnings of a resolved request, as every shell prints them.
fn lines(r: &ResolvedRequest) -> Vec<String> {
    r.warnings()
        .iter()
        .filter(|w| {
            matches!(
                w,
                Warning::HiddenCharacter(_) | Warning::HiddenCharactersOmitted(_)
            )
        })
        .map(ToString::to_string)
        .collect()
}

/// `count` headers named `X-0`, `X-1` and on, each with a zero-width space as its value.
fn marked_headers(count: usize) -> Vec<(String, &'static str)> {
    (0..count).map(|i| (format!("X-{i}"), "\u{200b}")).collect()
}

fn borrowed<'a>(headers: &'a [(String, &'static str)]) -> Vec<(&'a str, &'a str)> {
    headers.iter().map(|(n, v)| (n.as_str(), *v)).collect()
}

#[test]
fn a_warning_stays_four_words_wide() {
    // Results and sessions hold lists of these on deep stacks, so a variant must not widen it.
    assert_eq!(
        std::mem::size_of::<Warning>(),
        4 * std::mem::size_of::<usize>()
    );
}

#[test]
fn a_path_parameter_filled_from_a_variable_names_the_variable() {
    let r = resolved_params(
        "http://x.test/users/:id",
        &[("id", "{{id}}", "path")],
        &[("id", "4\u{200b}2")],
        &[],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the URL, from variable \"id\""]
    );
}

#[test]
fn a_path_parameter_filled_through_a_chain_names_the_variable_that_holds_the_character() {
    let r = resolved_params(
        "http://x.test/users/:id/posts/:post",
        &[("id", "7", "path"), ("post", "{{outer}}", "path")],
        &[("outer", "p-{{inner}}"), ("inner", "a\u{202e}b")],
        &[],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+202E in the URL, from variable \"inner\""]
    );
}

#[test]
fn a_path_parameter_value_the_file_wrote_names_no_variable() {
    let r = resolved_params(
        "http://x.test/users/:id",
        &[("id", "4\u{200b}{{n}}", "path")],
        &[("n", "2")],
        &[],
    );
    assert_eq!(lines(&r), ["hidden character U+200B in the URL"]);
}

#[test]
fn a_path_parameter_the_url_does_not_use_is_not_blamed() {
    let r = resolved_params(
        "http://x.test/users/{{who}}",
        &[("id", "{{spare}}", "path")],
        &[("spare", "4\u{200b}2"), ("who", "a\u{200b}b")],
        &[],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the URL, from variable \"who\""]
    );
}

#[test]
fn a_secret_path_parameter_names_its_variable_and_never_its_value() {
    let r = resolved_params(
        "http://x.test/users/:id",
        &[("id", "{{token}}", "path")],
        &[],
        &[("token", "s3cr\u{200b}et")],
    );
    let lines = lines(&r);
    assert_eq!(
        lines,
        ["hidden character U+200B in the URL, from variable \"token\""]
    );
    let debug = format!("{:?}", r.warnings());
    for text in lines.iter().chain([&debug]) {
        assert!(!text.contains("s3cr") && !text.contains("et\""), "{text}");
    }
}

#[test]
fn a_query_parameter_of_the_table_is_warned_about_once_through_the_url() {
    let r = resolved_params(
        "http://x.test/a?q=a\u{200b}b",
        &[("q", "a\u{200b}b", "query")],
        &[],
        &[],
    );
    assert_eq!(lines(&r), ["hidden character U+200B in the URL"]);
}

#[test]
fn the_ninth_place_is_counted_and_not_listed() {
    let headers = marked_headers(8);
    let r = resolved("http://x.test/a\u{202e}b", &borrowed(&headers), &[], &[]);
    let lines = lines(&r);
    assert_eq!(lines.len(), 9, "{lines:?}");
    assert_eq!(lines[0], "hidden character U+202E in the URL");
    assert_eq!(
        lines[7],
        "hidden character U+200B in the value of header \"X-6\""
    );
    assert_eq!(lines[8], "hidden characters in 1 more place are not listed");
    assert_eq!(
        r.warnings().last(),
        Some(&Warning::HiddenCharactersOmitted(1))
    );
}

#[test]
fn eight_places_are_all_listed() {
    let headers = marked_headers(8);
    let r = resolved("http://x.test/", &borrowed(&headers), &[], &[]);
    let lines = lines(&r);
    assert_eq!(lines.len(), 8, "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("hidden character U+200B"))
    );
}

#[test]
fn a_thousand_places_list_eight_and_count_the_rest() {
    let headers = marked_headers(1000);
    let r = resolved("http://x.test/", &borrowed(&headers), &[], &[]);
    let lines = lines(&r);
    assert_eq!(lines.len(), 9, "{lines:?}");
    assert_eq!(
        lines[8],
        "hidden characters in 992 more places are not listed"
    );
}

#[test]
fn a_header_written_twice_is_listed_once() {
    let r = resolved(
        "http://x.test/",
        &[
            ("X-A", "\u{200b}"),
            ("X-A", "\u{200b}"),
            ("X-B", "\u{200b}"),
        ],
        &[],
        &[],
    );
    assert_eq!(
        lines(&r),
        [
            "hidden character U+200B in the value of header \"X-A\"",
            "hidden character U+200B in the value of header \"X-B\"",
        ]
    );
}

#[test]
fn repeats_do_not_count_toward_the_places_left_out() {
    let mut headers = marked_headers(9);
    headers.extend(marked_headers(9));
    let r = resolved("http://x.test/", &borrowed(&headers), &[], &[]);
    assert_eq!(
        lines(&r).last().map(String::as_str),
        Some("hidden characters in 1 more place are not listed")
    );
}

#[test]
fn a_long_header_name_is_cut_short_in_the_warning() {
    let name = format!("X-{}", "a".repeat(70));
    let r = resolved("http://x.test/", &[(&name, "\u{200b}")], &[], &[]);
    assert_eq!(
        lines(&r),
        [format!(
            "hidden character U+200B in the value of header \"X-{}\u{2026}\"",
            "a".repeat(61)
        )]
    );
    let name = format!("X-{}", "a".repeat(62));
    let r = resolved("http://x.test/", &[(&name, "\u{200b}")], &[], &[]);
    assert_eq!(
        lines(&r),
        [format!(
            "hidden character U+200B in the value of header \"{name}\""
        )]
    );
}

#[test]
fn a_direction_override_in_the_url_is_named() {
    let r = resolved("http://x.test/a\u{202e}b", &[], &[], &[]);
    assert_eq!(lines(&r), ["hidden character U+202E in the URL"]);
    let [Warning::HiddenCharacter(found)] = r.warnings() else {
        panic!("{:?}", r.warnings());
    };
    assert_eq!(found.place, HiddenPlace::Url);
    assert_eq!(
        (found.code_point, found.more, found.variable.as_deref()),
        ('\u{202e}', 0, None)
    );
}

#[test]
fn a_zero_width_space_in_a_header_value_is_named() {
    let r = resolved("http://x.test/", &[("X-Token", "a\u{200b}b")], &[], &[]);
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the value of header \"X-Token\""]
    );
}

#[test]
fn a_hidden_character_in_a_header_name_is_named_with_the_name_made_visible() {
    let r = resolved("http://x.test/", &[("X\u{200b}Token", "v")], &[], &[]);
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the name of header \"X\u{fffd}Token\""]
    );
    // Such a name was already refused at send; the warning adds the code point.
    assert!(r.header_problem().is_some());
}

#[test]
fn each_place_warns_once_and_counts_the_rest() {
    let r = resolved(
        "http://x.test/\u{202e}a\u{200b}b\u{202c}",
        &[("X-A", "\u{200b}"), ("X-B", "fine")],
        &[],
        &[],
    );
    assert_eq!(
        lines(&r),
        [
            "hidden character U+202E and 2 more in the URL",
            "hidden character U+200B in the value of header \"X-A\"",
        ]
    );
}

#[test]
fn ordinary_international_text_is_not_flagged() {
    // A family emoji joined by U+200D, Persian with U+200C, and a heart with U+FE0F.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let persian = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}";
    let heart = "\u{2764}\u{fe0f}";
    for text in [family, persian, heart, "caf\u{e9}", "\u{65e5}\u{672c}"] {
        let r = resolved(
            &format!("http://x.test/{text}?q={text}"),
            &[("X-Text", text)],
            &[("word", text)],
            &[],
        );
        assert_eq!(lines(&r), [] as [&str; 0], "{text:?}");
        let r = resolved(
            "http://x.test/{{word}}",
            &[("X-Text", "{{word}}")],
            &[("word", text)],
            &[],
        );
        assert_eq!(lines(&r), [] as [&str; 0], "{text:?} through a variable");
    }
}

#[test]
fn a_clean_request_has_no_warning() {
    let r = resolved("http://x.test/a?b=c", &[("X-A", "plain\tvalue")], &[], &[]);
    assert_eq!(r.warnings(), []);
}

#[test]
fn a_secret_variable_is_named_and_its_value_never_printed() {
    let r = resolved(
        "http://x.test/{{token}}",
        &[("X-Token", "Bearer {{token}}")],
        &[],
        &[("token", "s3cr\u{200b}et")],
    );
    let lines = lines(&r);
    assert_eq!(
        lines,
        [
            "hidden character U+200B in the URL, from variable \"token\"",
            "hidden character U+200B in the value of header \"X-Token\", from variable \"token\"",
        ]
    );
    let debug = format!("{:?}", r.warnings());
    for text in lines.iter().chain([&debug]) {
        assert!(!text.contains("s3cr") && !text.contains("et\""), "{text}");
    }
}

#[test]
fn a_secret_inside_a_header_name_keeps_the_name_as_the_file_spells_it() {
    let r = resolved(
        "http://x.test/",
        &[("X-{{part}}", "v")],
        &[],
        &[("part", "hid\u{200b}den")],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the name of header \"X-{{part}}\", from variable \"part\""]
    );
}

#[test]
fn the_variable_that_holds_the_character_is_named_through_a_chain() {
    let r = resolved(
        "http://x.test/",
        &[("X-A", "{{outer}}")],
        &[("outer", "pre-{{inner}}"), ("inner", "a\u{202e}b")],
        &[],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+202E in the value of header \"X-A\", from variable \"inner\""]
    );
}

#[test]
fn a_character_the_file_wrote_names_no_variable() {
    let r = resolved(
        "http://x.test/",
        &[("X-A", "\u{200b}{{clean}}")],
        &[("clean", "ok")],
        &[],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the value of header \"X-A\""]
    );
}

/// Accepts one connection and returns the request head exactly as the bytes arrived.
async fn capture() -> (String, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.expect("accept");
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tcp.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
        }
        tcp.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .await
            .expect("reply");
        seen
    });
    (url, server)
}

fn holds(seen: &[u8], part: &[u8]) -> bool {
    seen.windows(part.len()).any(|w| w == part)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_is_sent_with_its_bytes_as_written_and_the_result_carries_the_warnings() {
    let (url, server) = capture().await;
    let dir = tree(
        &format!("{url}/a\u{202e}b"),
        &[("X-Token", "a\u{200b}b")],
        &[],
    );
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        RunOptions::new(),
        ContextOptions::new(),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.response.as_ref().map(|r| r.status()), Some(200));
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "hidden character U+202E in the URL",
            "hidden character U+200B in the value of header \"X-Token\"",
        ]
    );
    let seen = common::bounded(server).await.expect("server");
    assert!(
        seen.starts_with(b"GET /a%E2%80%AEb HTTP/1.1\r\n"),
        "{}",
        String::from_utf8_lossy(&seen)
    );
    assert!(
        holds(&seen, b"x-token: a\xe2\x80\x8bb\r\n"),
        "{}",
        String::from_utf8_lossy(&seen)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_a_script_named_after_a_secret_is_not_named() {
    let s = script_support::ok_server().await;
    let code = "req.setHeader(\"X-\" + bru.getEnvVar(\"pin\"), \"a\\u200bb\");";
    let dir = script_support::write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &script_support::scripted(
                "R",
                &format!("{}/r", s.uri()),
                &script_support::script("before-request", code),
                "",
            ),
        ),
    ]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "TOPSECRET9"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        ["hidden character U+200B in the value of a header whose name holds a secret"]
    );
    assert!(
        !format!("{:?}", result.warnings).contains("TOPSECRET9"),
        "{:?}",
        result.warnings
    );
    let sent = s.received_requests().await.expect("recorded");
    assert_eq!(
        sent[0].headers["x-topsecret9"].as_bytes(),
        "a\u{200b}b".as_bytes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_variable_a_script_named_after_a_secret_is_not_named() {
    let s = script_support::ok_server().await;
    let code = "const pin = bru.getEnvVar(\"pin\");\nbru.setVar(pin, \"a\\u200bb\");\nreq.setHeader(\"X-T\", \"{{\" + pin + \"}}\");";
    let dir = script_support::write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &script_support::scripted(
                "R",
                &format!("{}/r", s.uri()),
                &script_support::script("before-request", code),
                "",
            ),
        ),
    ]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "TOPSECRET9"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        ["hidden character U+200B in the value of header \"X-T\""]
    );
    assert!(
        !format!("{:?}", result.warnings).contains("TOPSECRET9"),
        "{:?}",
        result.warnings
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_parameter_from_a_variable_named_after_a_secret_is_not_named() {
    let s = script_support::ok_server().await;
    let code = "const pin = bru.getEnvVar(\"pin\");\nbru.setVar(pin, \"a\\u200bb\");\nbru.setVar(\"outer\", \"{{\" + pin + \"}}\");";
    let file = script_support::scripted(
        "R",
        &format!("{}/r/:id", s.uri()),
        &script_support::script("before-request", code),
        "",
    )
    .replacen(
        "runtime:",
        "  params:\n    - name: id\n      value: \"{{outer}}\"\n      type: path\nruntime:",
        1,
    );
    let dir = script_support::write_tree(&[("opencollection.yml", ROOT), ("r.yml", &file)]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "TOPSECRET9"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(shown, ["hidden character U+200B in the URL"]);
    assert!(
        !format!("{:?}", result.warnings).contains("TOPSECRET9"),
        "{:?}",
        result.warnings
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headers_a_script_named_after_a_secret_are_listed_once() {
    let s = script_support::ok_server().await;
    let code = "const pin = bru.getEnvVar(\"pin\");\nreq.setHeader(\"X-\" + pin, \"a\\u200bb\");\nreq.setHeader(\"Y-\" + pin, \"a\\u200bb\");";
    let dir = script_support::write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &script_support::scripted(
                "R",
                &format!("{}/r", s.uri()),
                &script_support::script("before-request", code),
                "",
            ),
        ),
    ]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "TOPSECRET9"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        ["hidden character U+200B in the value of a header whose name holds a secret"]
    );
}

// A short value is in too many names to stand for a secret in one, as for a script's own send.
#[test]
fn a_short_secret_leaves_a_header_name_named() {
    let r = resolved(
        "http://x.test/{{pin}}",
        &[("X-Key", "a\u{200b}b")],
        &[],
        &[("pin", "Ke")],
    );
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the value of header \"X-Key\""]
    );
}

/// The hidden-character lines of a send whose before-request script is `code`, with the
/// short secret `pin` in the URL.
async fn short_pin_lines(code: &str) -> Vec<String> {
    let s = script_support::ok_server().await;
    let dir = script_support::write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &script_support::scripted(
                "R",
                &format!("{}/r/{{{{pin}}}}", s.uri()),
                &script_support::script("before-request", code),
                "",
            ),
        ),
    ]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "Ke"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    result.warnings.iter().map(ToString::to_string).collect()
}

// A script's header holding a short secret it never read is named; one it read is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_secret_masks_a_script_header_name_only_when_the_script_read_it() {
    let unread = short_pin_lines("req.setHeader(\"X-Key\", \"a\\u200bb\");").await;
    assert_eq!(
        unread,
        ["hidden character U+200B in the value of header \"X-Key\""]
    );
    let read =
        short_pin_lines("req.setHeader(\"X-\" + bru.getEnvVar(\"pin\"), \"a\\u200bb\");").await;
    assert_eq!(
        read,
        ["hidden character U+200B in the value of a header whose name holds a secret"]
    );
}

// A name that is the whole of a short secret is that secret, not a name it happens to sit in.
#[test]
fn a_header_named_by_a_short_secret_whole_is_not_named() {
    let dir = tree("http://x.test/", &[], &[]);
    let path = dir.path().join("r.yml");
    let mut request = std::fs::read_to_string(&path).expect("reads");
    request.push_str(
        "  auth:\n    type: apikey\n    key: \"{{k}}\"\n    value: \"a\u{200b}b\"\n    placement: header\n",
    );
    std::fs::write(&path, request).expect("writes");
    let r = resolved_tree(dir, &[("k", "ab")]);
    assert_eq!(
        lines(&r),
        ["hidden character U+200B in the value of a header whose name holds a secret"]
    );
}
