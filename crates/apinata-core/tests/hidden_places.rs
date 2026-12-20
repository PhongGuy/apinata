//! A send also checks its auth inputs, its form and multipart fields and its body for hidden
//! characters. A body is checked for direction controls only, and a file's bytes never.

use crate::common::{self, ROOT, at, write_tree};
use crate::oauth2_support::{CLIENT_SECRET, Fixture, client_credentials, settings};
use crate::script_support;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, HiddenPlace, ItemPath,
    RequestResult, ResolvedRequest, RunError, RunOptions, TokenCache, VarContext, Warning,
    send_one,
};
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A value no warning, error or Debug output may ever hold.
const PIN: &str = "PIN-5d1e-SECRET";

/// A POST to `url` with `under` indented under `http:`.
fn post_to(url: &str, under: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}\"\n{under}"
    )
}

/// Resolves `request` over environment `vars` and the sensitive overrides.
fn resolved_file(
    request: &str,
    vars: &[(&str, &str)],
    sensitive: &[(&str, &str)],
) -> ResolvedRequest {
    let env = "name: dev\nvariables:\n".to_owned()
        + &vars
            .iter()
            .map(|(k, v)| format!("  - name: {k}\n    value: \"{v}\"\n"))
            .collect::<String>();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &env),
        ("r.yml", request),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let mut opts = ContextOptions::new().env("dev");
    for (k, v) in sensitive {
        opts = opts.sensitive_env_var(*k, *v);
    }
    let ctx = VarContext::new(&c, opts).expect("context");
    at(&c, &ctx, "r.yml").expect("resolves")
}

/// A POST to a fixed host with `under` indented under `http:`, resolved.
fn resolved(under: &str, vars: &[(&str, &str)], sensitive: &[(&str, &str)]) -> ResolvedRequest {
    resolved_file(&post_to("http://x.test/a", under), vars, sensitive)
}

/// The hidden-character warnings, as every shell prints them.
fn lines(warnings: &[Warning]) -> Vec<String> {
    warnings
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

/// Fails when a warning, as text or as Debug, holds `secret`.
fn assert_warnings_lack(warnings: &[Warning], secret: &str) {
    for line in warnings.iter().map(ToString::to_string) {
        assert!(!line.contains(secret), "{line}");
    }
    let debug = format!("{warnings:?}");
    assert!(!debug.contains(secret), "{debug}");
}

/// Fails when a warning of `r`, as text or as Debug, or `r`'s own Debug holds `secret`.
fn assert_no_secret(r: &ResolvedRequest, secret: &str) {
    assert_warnings_lack(r.warnings(), secret);
    let debug = format!("{r:?}");
    assert!(!debug.contains(secret), "{debug}");
}

fn json_body(text: &str) -> String {
    format!("  body:\n    type: json\n    data: '{text}'\n")
}

fn text_body(text: &str) -> String {
    format!("  body:\n    type: text\n    data: \"{text}\"\n")
}

/// `form-urlencoded` rows of name and value.
fn form(rows: &[(&str, &str)]) -> String {
    let mut body = "  body:\n    type: form-urlencoded\n    data:\n".to_owned();
    for (name, value) in rows {
        body.push_str(&format!(
            "      - name: \"{name}\"\n        value: \"{value}\"\n"
        ));
    }
    body
}

/// `multipart-form` rows of name, type (`text` or `file`) and value.
fn multipart(rows: &[(&str, &str, &str)]) -> String {
    let mut body = "  body:\n    type: multipart-form\n    data:\n".to_owned();
    for (name, kind, value) in rows {
        let value = match *kind {
            "file" => format!("[\"{value}\"]"),
            _ => format!("\"{value}\""),
        };
        body.push_str(&format!(
            "      - name: \"{name}\"\n        type: {kind}\n        value: {value}\n"
        ));
    }
    body
}

fn basic(username: &str, password: &str) -> String {
    format!(
        "  auth:\n    type: basic\n    username: \"{username}\"\n    password: \"{password}\"\n"
    )
}

fn apikey(key: &str, value: &str, placement: &str) -> String {
    format!(
        "  auth:\n    type: apikey\n    key: \"{key}\"\n    value: \"{value}\"\n    placement: {placement}\n"
    )
}

#[test]
fn a_basic_auth_username_is_named_by_its_field() {
    let r = resolved(&basic("ad\u{200b}min", "pw"), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B in the username of basic auth"]
    );
    let [Warning::HiddenCharacter(found)] = r.warnings() else {
        panic!("{:?}", r.warnings());
    };
    assert_eq!(found.place, HiddenPlace::Auth("username of basic auth"));
}

#[test]
fn a_secret_basic_auth_password_names_its_variable_and_never_its_value() {
    let secret = format!("{PIN}\u{200b}\u{200b}tail");
    let r = resolved(&basic("admin", "{{pw}}"), &[], &[("pw", &secret)]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B and 1 more in the password of basic auth, from variable \"pw\""]
    );
    assert_no_secret(&r, PIN);
    assert_no_secret(&r, "tail");
}

#[test]
fn a_basic_auth_password_the_file_wrote_is_never_printed() {
    let r = resolved(&basic("admin", &format!("{PIN}\u{202e}x")), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+202E in the password of basic auth"]
    );
    for line in lines(r.warnings()) {
        assert!(!line.contains(PIN), "{line}");
    }
    assert!(!format!("{:?}", r.warnings()).contains(PIN));
}

#[test]
fn an_api_key_in_the_query_is_named_by_its_fields() {
    let secret = format!("{PIN}\u{200b}");
    let r = resolved(
        &apikey("api\u{200b}key", "{{key}}", "query"),
        &[],
        &[("key", &secret)],
    );
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+200B in the API key name",
            "hidden character U+200B in the API key value, from variable \"key\"",
        ]
    );
    assert_no_secret(&r, PIN);
    // The parsed URL holds both percent-encoded, so only the fields can show them.
    assert!(r.url().contains("api%E2%80%8Bkey="), "{}", r.url());
}

#[test]
fn an_api_key_in_a_header_is_reported_once_as_its_header() {
    let r = resolved(&apikey("X-Key", "a\u{200b}b", "header"), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B in the value of header \"X-Key\""]
    );
}

#[test]
fn an_api_key_whose_name_is_empty_is_not_sent_and_not_checked() {
    let r = resolved(
        &apikey("{{none}}", "a\u{200b}b", "query"),
        &[("none", "")],
        &[],
    );
    assert_eq!(lines(r.warnings()), [] as [&str; 0]);
}

#[test]
fn clean_auth_inputs_have_no_warning() {
    for auth in [
        basic("admin", "pw"),
        basic("\u{0645}\u{06cc}\u{200c}\u{062e}", "caf\u{e9}"),
        apikey("api_key", "k1", "query"),
        apikey("X-Key", "k1", "header"),
    ] {
        let r = resolved(&auth, &[], &[]);
        assert_eq!(r.warnings(), [], "{auth}");
    }
}

#[test]
fn a_form_field_name_and_value_are_named() {
    let r = resolved(
        &form(&[("na\u{200b}me", "v"), ("note", "{{note}}"), ("ok", "fine")]),
        &[("note", "a\u{202e}b")],
        &[],
    );
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+200B in the name of form field \"na\u{fffd}me\"",
            "hidden character U+202E in the value of form field \"note\", from variable \"note\"",
        ]
    );
    let [
        Warning::HiddenCharacter(name),
        Warning::HiddenCharacter(value),
    ] = r.warnings()
    else {
        panic!("{:?}", r.warnings());
    };
    assert_eq!(
        name.place,
        HiddenPlace::FieldName(Some("na\u{200b}me".to_owned()))
    );
    assert_eq!(
        value.place,
        HiddenPlace::FieldValue(Some("note".to_owned()))
    );
}

#[test]
fn a_form_field_is_named_as_the_file_spells_it() {
    let r = resolved(
        &form(&[("{{k}}", "v")]),
        &[],
        &[("k", &format!("{PIN}\u{200b}"))],
    );
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B in the name of form field \"{{k}}\", from variable \"k\""]
    );
    assert_warnings_lack(r.warnings(), PIN);
}

#[test]
fn a_form_field_whose_name_holds_a_secret_is_not_named() {
    // The file spells the secret's value in a field name, and a header substitutes it.
    let under = format!(
        "  headers:\n    - name: X-Pin\n      value: \"{{{{pin}}}}\"\n{}",
        form(&[
            (&format!("f-{PIN}"), "a\u{200b}b"),
            (&format!("g\u{200b}{PIN}"), "v")
        ])
    );
    let r = resolved(&under, &[], &[("pin", PIN)]);
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+200B in the value of a form field whose name holds a secret",
            "hidden character U+200B in the name of a form field whose name holds a secret",
        ]
    );
    assert_warnings_lack(r.warnings(), PIN);
}

#[test]
fn a_secret_form_value_names_its_variable_and_never_its_value() {
    let secret = format!("{PIN}\u{200b}");
    let r = resolved(&form(&[("token", "{{t}}")]), &[], &[("t", &secret)]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B in the value of form field \"token\", from variable \"t\""]
    );
    assert_no_secret(&r, PIN);
}

#[test]
fn a_disabled_form_field_is_not_checked() {
    let under = "  body:\n    type: form-urlencoded\n    data:\n      - name: a\n        value: \"x\u{200b}y\"\n        disabled: true\n";
    let r = resolved(under, &[], &[]);
    assert_eq!(r.warnings(), []);
}

#[test]
fn a_multipart_field_name_value_and_file_path_are_named() {
    let r = resolved(
        &multipart(&[
            ("ti\u{200b}tle", "text", "plain"),
            ("note", "text", "a\u{202e}b"),
            ("up", "file", "{{dir}}/a.bin"),
            ("ok", "file", "b.bin"),
        ]),
        &[("dir", "files\u{200b}")],
        &[],
    );
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+200B in the name of form field \"ti\u{fffd}tle\"",
            "hidden character U+202E in the value of form field \"note\"",
            "hidden character U+200B in the file path of form field \"up\", from variable \"dir\"",
        ]
    );
    let places: Vec<&HiddenPlace> = (r.warnings().iter())
        .filter_map(|w| match w {
            Warning::HiddenCharacter(found) => Some(&found.place),
            _ => None,
        })
        .collect();
    assert_eq!(
        places,
        [
            &HiddenPlace::FieldName(Some("ti\u{200b}tle".to_owned())),
            &HiddenPlace::FieldValue(Some("note".to_owned())),
            &HiddenPlace::FieldFile(Some("up".to_owned())),
        ]
    );
}

#[test]
fn a_multipart_field_with_several_files_is_listed_once_per_finding() {
    let under = "  body:\n    type: multipart-form\n    data:\n      - name: \"u\u{200b}p\"\n        type: file\n        value: [\"a\u{200b}.bin\", \"b\u{200b}.bin\", \"c.bin\"]\n";
    let r = resolved(under, &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+200B in the name of form field \"u\u{fffd}p\"",
            "hidden character U+200B in the file path of form field \"u\u{fffd}p\"",
        ]
    );
}

#[test]
fn clean_and_multilingual_fields_have_no_warning() {
    let persian = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}";
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    for body in [
        form(&[("a", "1"), (persian, family)]),
        multipart(&[("a", "text", "1"), (persian, "text", family)]),
        multipart(&[("up", "file", "files/\u{65e5}\u{672c}.bin")]),
    ] {
        let r = resolved(&body, &[], &[]);
        assert_eq!(r.warnings(), [], "{body}");
    }
}

#[test]
fn a_direction_override_inside_a_json_string_is_named() {
    let r = resolved(&json_body("{\"amount\": \"1\u{202e}00\"}"), &[], &[]);
    assert_eq!(lines(r.warnings()), ["hidden character U+202E in the body"]);
    let [Warning::HiddenCharacter(found)] = r.warnings() else {
        panic!("{:?}", r.warnings());
    };
    assert_eq!(found.place, HiddenPlace::Body);
    assert_eq!(
        (found.code_point, found.more, found.variable.as_deref()),
        ('\u{202e}', 0, None)
    );
}

#[test]
fn a_direction_control_from_a_variable_names_the_variable_and_counts_the_rest() {
    let r = resolved(
        &json_body("{\"a\": \"{{amount}}\", \"b\": \"\u{2069}\"}"),
        &[("amount", "1\u{2066}0\u{202c}0")],
        &[],
    );
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+2066 and 2 more in the body, from variable \"amount\""]
    );
}

#[test]
fn a_secret_in_the_body_is_never_printed() {
    let secret = format!("{PIN}\u{202e}tail");
    let r = resolved(
        &json_body("{\"pin\": \"{{pin}}\"}"),
        &[],
        &[("pin", &secret)],
    );
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+202E in the body, from variable \"pin\""]
    );
    assert_no_secret(&r, PIN);
    assert_no_secret(&r, "tail");
}

#[test]
fn every_text_body_kind_is_checked_for_direction_controls() {
    for kind in ["json", "text", "xml", "sparql"] {
        let under = format!("  body:\n    type: {kind}\n    data: \"<a>x\u{202d}y</a>\"\n");
        let r = resolved(&under, &[], &[]);
        assert_eq!(
            lines(r.warnings()),
            ["hidden character U+202D in the body"],
            "{kind}"
        );
    }
}

#[test]
fn an_ordinary_multilingual_body_has_no_warning() {
    let persian = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}";
    let bengali = "\u{0995}\u{09cd}\u{200d}\u{09b7} \u{09b0}\u{200d}\u{09cd}\u{09af}";
    let arabic = "\u{0647}\u{200d} \u{0633}\u{0644}\u{0627}\u{0645}\u{200c}\u{0647}\u{0627}";
    let hebrew = "\u{05e9}\u{05dc}\u{05d5}\u{05dd}\u{200f} (abc)\u{200e}";
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
    let flag = "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}";
    // What a body may hold that a field would be warned about: a lone zero-width space, a
    // word joiner, a soft hyphen and a byte order mark.
    let loose = "a\u{200b}b \u{2060} co\u{ad}op \u{feff}";
    let all = [persian, bengali, arabic, hebrew, family, flag, loose].join(" ");
    for body in [text_body(&all), json_body(&format!("{{\"t\": \"{all}\"}}"))] {
        let r = resolved(&body, &[], &[]);
        assert_eq!(r.warnings(), [], "{body}");
    }
    let r = resolved(&text_body("{{t}}"), &[("t", &all)], &[]);
    assert_eq!(r.warnings(), []);
}

#[test]
fn a_clean_body_has_no_warning() {
    let r = resolved(&json_body("{\"a\": [1, 2, {\"b\": null}]}"), &[], &[]);
    assert_eq!(r.warnings(), []);
}

/// A GraphQL POST with `query` and `variables` as its body texts.
fn graphql(query: &str, variables: &str) -> String {
    format!(
        "info:\n  name: r\n  type: graphql\n  seq: 1\ngraphql:\n  method: POST\n  url: \"http://x.test/g\"\n  body:\n    query: \"{query}\"\n    variables: '{variables}'\n"
    )
}

#[test]
fn a_graphql_query_and_its_variables_are_checked_as_one_body() {
    let r = resolved_file(&graphql("{ a(x: \\\"p\u{202e}q\\\") }", "{}"), &[], &[]);
    assert_eq!(lines(r.warnings()), ["hidden character U+202E in the body"]);
    let r = resolved_file(
        &graphql("{ a }", "{\"name\": \"{{who}}\"}"),
        &[("who", "x\u{202b}y")],
        &[],
    );
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+202B in the body, from variable \"who\""]
    );
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let r = resolved_file(
        &graphql("{ a }", &format!("{{\"name\": \"a\u{200b}b {family}\"}}")),
        &[],
        &[],
    );
    assert_eq!(r.warnings(), []);
}

#[test]
fn a_file_body_and_a_file_part_are_not_read_for_the_check() {
    // The bytes of a file are sent as they are and never shown as text, so none is scanned;
    // a file body's path is not interpolated and is not checked either.
    let marked = "x\u{202e}y\u{200b}z";
    let file_body = "  body:\n    type: file\n    data:\n      - filePath: \"b\u{200b}in/a.txt\"\n        contentType: text/plain\n        selected: true\n";
    for under in [file_body.to_owned(), multipart(&[("up", "file", "a.txt")])] {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.txt", marked),
            ("b\u{200b}in/a.txt", marked),
            ("r.yml", &post_to("http://x.test/a", &under)),
        ]);
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let r = at(&c, &ctx, "r.yml").expect("resolves");
        assert_eq!(r.warnings(), [], "{under}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sent_file_part_and_file_body_carry_no_warning_for_their_bytes() {
    let s = script_support::ok_server().await;
    let marked = "x\u{202e}y\u{200b}z";
    let file_body = "  body:\n    type: file\n    data:\n      - filePath: a.txt\n        contentType: text/plain\n        selected: true\n";
    for under in [file_body.to_owned(), multipart(&[("up", "file", "a.txt")])] {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.txt", marked),
            ("r.yml", &post_to(&format!("{}/r", s.uri()), &under)),
        ]);
        let (result, _ctx) = script_support::send_full(
            dir.path(),
            "r.yml",
            RunOptions::new(),
            ContextOptions::new(),
            ExecOptions::new(),
        )
        .await;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.warnings, [], "{under}");
    }
    let sent = s.received_requests().await.expect("recorded");
    assert_eq!(sent.len(), 2);
    for request in &sent {
        let body = String::from_utf8_lossy(&request.body);
        assert!(body.contains(marked), "{body}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_body_and_fields_are_sent_with_their_bytes_as_written() {
    let s = script_support::ok_server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &post_to(
                &format!("{}/r", s.uri()),
                &(basic("ad\u{200b}min", "pw") + &json_body("{\"a\": \"1\u{202e}0\"}")),
            ),
        ),
    ]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        RunOptions::new(),
        ContextOptions::new(),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(
        lines(&result.warnings),
        [
            "hidden character U+200B in the username of basic auth",
            "hidden character U+202E in the body",
        ]
    );
    let sent = s.received_requests().await.expect("recorded");
    assert_eq!(sent[0].body, "{\"a\": \"1\u{202e}0\"}".as_bytes());
    // base64 of `ad<U+200B>min:pw`.
    assert_eq!(
        sent[0].headers["authorization"].as_bytes(),
        b"Basic YWTigIttaW46cHc="
    );
}

/// `count` header rows named `X-0`, `X-1` and on, each with a zero-width space as its value.
fn marked_headers(count: usize) -> String {
    let mut rows = "  headers:\n".to_owned();
    for i in 0..count {
        rows.push_str(&format!("    - name: X-{i}\n      value: \"\u{200b}\"\n"));
    }
    rows
}

#[test]
fn old_and_new_places_share_the_cap_in_the_order_checked() {
    let under =
        marked_headers(6) + &basic("ad\u{200b}min", "p\u{200b}w") + &json_body("\"\u{202e}\"");
    let r = resolved_file(&post_to("http://x.test/a\u{202e}b", &under), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+202E in the URL",
            "hidden character U+200B in the username of basic auth",
            "hidden character U+200B in the password of basic auth",
            "hidden character U+202E in the body",
            "hidden character U+200B in the value of header \"X-0\"",
            "hidden character U+200B in the value of header \"X-1\"",
            "hidden character U+200B in the value of header \"X-2\"",
            "hidden character U+200B in the value of header \"X-3\"",
            "hidden characters in 2 more places are not listed",
        ]
    );
}

#[test]
fn a_thousand_marked_fields_cannot_crowd_out_the_places_before_them() {
    let rows: Vec<(String, &str)> = (0..1000).map(|i| (format!("f{i}"), "\u{200b}")).collect();
    let rows: Vec<(&str, &str)> = rows.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let under = marked_headers(3) + &apikey("k\u{200b}", "v\u{200b}", "query") + &form(&rows);
    let r = resolved_file(&post_to("http://x.test/a\u{202e}b", &under), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        [
            "hidden character U+202E in the URL",
            "hidden character U+200B in the API key name",
            "hidden character U+200B in the API key value",
            "hidden character U+200B in the value of header \"X-0\"",
            "hidden character U+200B in the value of header \"X-1\"",
            "hidden character U+200B in the value of header \"X-2\"",
            "hidden character U+200B in the value of form field \"f0\"",
            "hidden character U+200B in the value of form field \"f1\"",
            "hidden characters in 998 more places are not listed",
        ]
    );
}

#[test]
fn a_long_field_name_is_cut_short_in_the_warning() {
    let name = "n".repeat(70);
    let r = resolved(&form(&[(&name, "\u{200b}")]), &[], &[]);
    assert_eq!(
        lines(r.warnings()),
        [format!(
            "hidden character U+200B in the value of form field \"{}\u{2026}\"",
            "n".repeat(63)
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_variable_a_script_named_after_a_secret_is_not_named() {
    let s = script_support::ok_server().await;
    let code = "const pin = bru.getEnvVar(\"pin\");\nbru.setVar(pin, \"a\\u202eb\");\nreq.setBody(\"{{\" + pin + \"}}\");";
    let file = script_support::scripted(
        "R",
        &format!("{}/r", s.uri()),
        &script_support::script("before-request", code),
        "",
    )
    .replacen("method: GET", "method: POST", 1)
    .replacen(
        "runtime:",
        "  body:\n    type: text\n    data: \"x\"\nruntime:",
        1,
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &file)]);
    let (result, _ctx) = script_support::send_full(
        dir.path(),
        "r.yml",
        script_support::on(),
        ContextOptions::new().sensitive_env_var("pin", "TOPSECRET9"),
        ExecOptions::new(),
    )
    .await;
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(
        lines(&result.warnings),
        ["hidden character U+202E in the body"]
    );
    assert!(
        !format!("{:?}", result.warnings).contains("TOPSECRET9"),
        "{:?}",
        result.warnings
    );
}

/// Fails when any text or Debug output of `result` holds `secret`.
fn assert_absent(result: &RequestResult, secret: &str) {
    for line in result.warnings.iter().map(ToString::to_string) {
        assert!(!line.contains(secret), "{line}");
    }
    let error = result.error.as_ref().map(ToString::to_string);
    let error = error.unwrap_or_default();
    assert!(!error.contains(secret), "{error}");
    assert!(!format!("{:?}", result.warnings).contains(secret));
    assert!(!format!("{result:?}").contains(secret));
}

async fn send(fx: &Fixture) -> RequestResult {
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let item = ItemPath::new("r.yml").expect("path");
    common::bounded(send_one(
        item,
        fx.request("r.yml"),
        &fx.ctx,
        &exec,
        &RunOptions::new(),
        &CancelHandle::new(),
    ))
    .await
}

#[tokio::test]
async fn a_failed_token_fetch_keeps_the_warnings_of_the_body_and_the_fields() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"invalid_client\"}"))
        .mount(&s)
        .await;
    let auth = format!(
        "  auth:\n{}",
        client_credentials(&s.uri(), &settings(true, true))
    );
    let secret = format!("{PIN}\u{200b}");
    for (body, wanted) in [
        (
            json_body("{\"a\": \"{{pin}}\u{202e}\"}"),
            "hidden character U+202E in the body",
        ),
        (
            form(&[("token", "{{pin}}")]),
            "hidden character U+200B in the value of form field \"token\", from variable \"pin\"",
        ),
        (
            multipart(&[("up", "file", "{{pin}}.bin")]),
            "hidden character U+200B in the file path of form field \"up\", from variable \"pin\"",
        ),
    ] {
        let request = post_to(&format!("{}/r", s.uri()), &(body + &auth));
        let fx = Fixture::with(
            &[("opencollection.yml", ROOT), ("r.yml", &request)],
            ContextOptions::new().sensitive_env_var("pin", secret.clone()),
            TokenCache::in_memory(),
        );
        let result = send(&fx).await;
        assert!(
            matches!(result.error, Some(RunError::OAuth2(_))),
            "{:?}",
            result.error
        );
        assert_eq!(lines(&result.warnings), [wanted]);
        assert_absent(&result, PIN);
        assert_absent(&result, CLIENT_SECRET);
    }
    // Only token requests went out.
    let seen = s.received_requests().await.expect("recorded");
    assert!(seen.iter().all(|r| r.url.path() == "/token"), "{seen:?}");
}

#[test]
fn a_secret_api_key_name_is_named_by_its_field_only() {
    let secret = format!("{PIN}\u{200b}");
    let r = resolved(&apikey("{{pin}}", "v", "query"), &[], &[("pin", &secret)]);
    assert_eq!(
        lines(r.warnings()),
        ["hidden character U+200B in the API key name, from variable \"pin\""]
    );
    assert_warnings_lack(r.warnings(), PIN);
}

#[tokio::test]
async fn a_failed_connect_keeps_the_auth_warnings_without_the_secret() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let secret = format!("{PIN}\u{200b}");
    for (auth, wanted) in [
        (
            basic("{{pin}}", "x"),
            "hidden character U+200B in the username of basic auth, from variable \"pin\"",
        ),
        (
            basic("u", "{{pin}}"),
            "hidden character U+200B in the password of basic auth, from variable \"pin\"",
        ),
        (
            apikey("k", "{{pin}}", "query"),
            "hidden character U+200B in the API key value, from variable \"pin\"",
        ),
    ] {
        let fx = Fixture::with(
            &[
                ("opencollection.yml", ROOT),
                ("r.yml", &post_to(&closed, &auth)),
            ],
            ContextOptions::new().sensitive_env_var("pin", secret.clone()),
            TokenCache::in_memory(),
        );
        let result = send(&fx).await;
        assert!(result.error.is_some() && result.response.is_none());
        assert_eq!(lines(&result.warnings), [wanted]);
        assert_absent(&result, PIN);
    }
}
