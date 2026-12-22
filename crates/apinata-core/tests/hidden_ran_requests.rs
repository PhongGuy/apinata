//! A request a script runs with `bru.runRequest` is checked like a direct send, and what is
//! found is listed on the row of the request whose script ran it, naming the request ran.

use crate::hidden_script_sends::{PIN, accepting, assert_no_pin, lines, marked_headers, sent_tree};
use crate::script_support::{console, on, script, scripted};

use apinata_core::{ExecOptions, HiddenPlace, Outcome, RequestResult, Warning};
use std::sync::Arc;
use wiremock::MockServer;

/// A request of `method` to `url` with `under` indented under `http:` and `rest` after it.
fn request(method: &str, url: &str, under: &str, rest: &str) -> String {
    format!(
        "info:\n  name: N\n  type: http\n  seq: 2\nhttp:\n  method: {method}\n  url: \"{url}\"\n{under}{rest}"
    )
}

/// A clean caller `r.yml` on `s` whose before-request script is `code`.
fn caller(s: &MockServer, code: &str) -> String {
    scripted(
        "R",
        &format!("{}/r", s.uri()),
        &script("before-request", code),
        "",
    )
}

/// Sends the caller with `code` over the nested request `files`.
async fn ran(s: &MockServer, code: &str, files: &[(&str, &str)]) -> RequestResult {
    let caller = caller(s, code);
    let mut all = vec![("r.yml", caller.as_str())];
    all.extend_from_slice(files);
    sent_tree(&all, on(), ExecOptions::new()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_requests_url_form_field_and_basic_auth_are_reported_on_the_callers_row() {
    let s = accepting().await;
    let get = request("GET", &format!("{}/u/{{{{id}}}}", s.uri()), "", "");
    let form = "  body:\n    type: form-urlencoded\n    data:\n      - name: note\n        value: \"a\u{200b}b\"\n";
    let post = request("POST", &format!("{}/f", s.uri()), form, "");
    let auth = "  auth:\n    type: basic\n    username: \"ad\u{200b}min\"\n    password: pw\n";
    let login = request("GET", &format!("{}/l", s.uri()), auth, "");
    let code = r#"bru.setVar("id", "4\u200b2");
for (const path of ["users/get", "forms/post.yml", "login"]) await bru.runRequest(path);"#;
    let files = [
        ("users/get.yml", get.as_str()),
        ("forms/post.yml", post.as_str()),
        ("login.yml", login.as_str()),
    ];
    let result = ran(&s, code, &files).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [
            "hidden character U+200B in the URL of request \"users/get.yml\" that a script ran, from variable \"id\"",
            "hidden character U+200B in the value of form field \"note\" of request \"forms/post.yml\" that a script ran",
            "hidden character U+200B in the username of basic auth of request \"login.yml\" that a script ran",
        ]
    );
    let Warning::HiddenCharacter(finding) = &result.warnings[0] else {
        panic!("{:?}", result.warnings);
    };
    assert_eq!(
        finding.place,
        HiddenPlace::RanRequest {
            path: Some("users/get.yml".to_owned()),
            inner: Box::new(HiddenPlace::Url),
        }
    );
    assert_eq!(finding.variable.as_deref(), Some("id"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_request_ran_two_hundred_times_is_listed_once() {
    let s = accepting().await;
    let nested = request("GET", &format!("{}/n\u{200b}", s.uri()), "", "");
    let code = "for (let i = 0; i < 200; i++) await bru.runRequest('n');";
    let result = ran(&s, code, &[("n.yml", &nested)]).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        ["hidden character U+200B in the URL of request \"n.yml\" that a script ran"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_over_its_own_limit_ran_in_a_loop_counts_its_unlisted_places_once() {
    let s = accepting().await;
    let headers = format!("  headers:\n{}", marked_headers(11));
    let nested = request("GET", &format!("{}/n", s.uri()), &headers, "");
    let code = "for (let i = 0; i < 20; i++) await bru.runRequest('n');";
    let result = ran(&s, code, &[("n.yml", &nested)]).await;
    let shown = lines(&result);
    assert_eq!(shown.len(), 9, "{shown:?}");
    assert_eq!(
        shown[0],
        "hidden character U+200B in the value of header \"X-0\" of request \"n.yml\" that a script ran"
    );
    assert_eq!(
        shown[8],
        "hidden characters in 3 more places are not listed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_callers_own_places_come_first_and_nested_ones_are_counted() {
    let s = accepting().await;
    let nested_headers = format!("  headers:\n{}", marked_headers(5));
    let nested = request("GET", &format!("{}/n", s.uri()), &nested_headers, "");
    let caller = format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/r\"\n  headers:\n{}runtime:\n  scripts:\n{}",
        s.uri(),
        marked_headers(8),
        script("before-request", "await bru.runRequest('n');")
    );
    let files = [("r.yml", caller.as_str()), ("n.yml", nested.as_str())];
    let result = sent_tree(&files, on(), ExecOptions::new()).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    let shown = lines(&result);
    assert_eq!(shown.len(), 9, "{shown:?}");
    for (i, line) in shown[..8].iter().enumerate() {
        assert_eq!(
            *line,
            format!("hidden character U+200B in the value of header \"X-{i}\"")
        );
    }
    assert_eq!(
        shown[8],
        "hidden characters in 5 more places are not listed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_levels_down_only_the_innermost_request_is_named() {
    let s = accepting().await;
    // `a` runs `deep/b` and sends a request of its own; both findings climb two rows.
    let inner_code = format!(
        "await bru.runRequest('deep/b');\nawait bru.sendRequest(\"{}/own\\u202e\");",
        s.uri()
    );
    let a = scripted(
        "A",
        &format!("{}/a", s.uri()),
        &script("before-request", &inner_code),
        "",
    );
    let b = request("GET", &format!("{}/b\u{200b}", s.uri()), "", "");
    let files = [("a.yml", a.as_str()), ("deep/b.yml", b.as_str())];
    let result = ran(&s, "await bru.runRequest('a');", &files).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [
            "hidden character U+200B in the URL of request \"deep/b.yml\" that a script ran",
            "hidden character U+202E in the URL of a request the scripts of request \"a.yml\" sent",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_label_that_holds_a_secret_is_masked_and_the_script_gets_no_warning() {
    let s = accepting().await;
    // `own` names a header after a secret its own script reads; `spelled` writes the secret
    // out in a header name, which only the caller's read makes known; the last request's
    // very path is the secret.
    let own_code = "req.setHeader(\"X-\" + bru.getEnvVar(\"pin\"), \"a\\u200bb\");";
    let own = scripted(
        "O",
        &format!("{}/own", s.uri()),
        &script("before-request", own_code),
        "",
    );
    let spelled_headers = format!("  headers:\n    - name: X-{PIN}\n      value: \"a\u{200b}\"\n");
    let spelled = request("GET", &format!("{}/s", s.uri()), &spelled_headers, "");
    let named = request("GET", &format!("{}/p\u{202e}", s.uri()), "", "");
    let named_path = format!("{PIN}.yml");
    let code = r#"const seen = [];
for (const path of ["own", "spelled", bru.getEnvVar("pin")]) {
  const r = await bru.runRequest(path);
  seen.push(Object.keys(r).sort().join(), JSON.stringify(r));
}
console.log(/hidden|U\+20|script ran/i.test(seen.join("\n")) ? "LEAK" : "nothing");
console.log(seen[0]);"#;
    let files = [
        ("own.yml", own.as_str()),
        ("spelled.yml", spelled.as_str()),
        (named_path.as_str(), named.as_str()),
    ];
    let result = ran(&s, code, &files).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [
            "hidden character U+200B in the value of a header whose name holds a secret of request \"own.yml\" that a script ran",
            "hidden character U+200B in the value of a header whose name holds a secret of request \"spelled.yml\" that a script ran",
            "hidden character U+202E in the URL of a request a script ran",
        ]
    );
    assert_eq!(
        console(&result),
        [
            "log:nothing",
            "log:data,dataBuffer,duration,headers,size,status,statusText,url"
        ]
    );
    assert_no_pin(&result);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_send_refused_for_its_host_still_reports() {
    let s = accepting().await;
    let nested = request("GET", "http://api.example.com/x\u{200b}", "", "");
    let code = "const r = await bru.runRequest('n');\nconsole.log(typeof r.error, r.status);";
    let caller = caller(&s, code);
    let files = [("r.yml", caller.as_str()), ("n.yml", nested.as_str())];
    let exec = ExecOptions::new().host_policy(Arc::new(|host: &str| host == "127.0.0.1"));
    let result = sent_tree(&files, on(), exec).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(console(&result), ["log:string undefined"]);
    assert_eq!(
        lines(&result),
        ["hidden character U+200B in the URL of request \"n.yml\" that a script ran"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_warning_of_another_kind_follows_the_hidden_character() {
    let s = accepting().await;
    let nested = request(
        "GET",
        &format!("{}/n\u{200b}", s.uri()),
        "",
        "settings:\n  encodeUrl: false\n",
    );
    let result = ran(&s, "await bru.runRequest('n');", &[("n.yml", &nested)]).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(result.warnings.len(), 2, "{:?}", result.warnings);
    assert!(matches!(result.warnings[0], Warning::HiddenCharacter(_)));
    assert_eq!(
        result.warnings[1],
        Warning::RanRequest {
            path: Some("n.yml".into()),
            warning: Box::new(Warning::EncodeUrlIgnored),
        }
    );
}

// The same nested request sent on its own warns about its setting unwrapped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_ran_alone_does_warn_about_its_setting() {
    let s = accepting().await;
    let alone = request(
        "GET",
        &format!("{}/n", s.uri()),
        "",
        "settings:\n  encodeUrl: false\n",
    );
    let result = sent_tree(&[("r.yml", &alone)], on(), ExecOptions::new()).await;
    assert!(
        result.warnings.contains(&Warning::EncodeUrlIgnored),
        "{:?}",
        result.warnings
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_the_script_never_awaits_still_reports() {
    let s = accepting().await;
    let nested = request("GET", &format!("{}/n\u{200b}", s.uri()), "", "");
    let code = "bru.runRequest('n').catch(() => {});\nbru.runRequest = undefined;";
    let result = ran(&s, code, &[("n.yml", &nested)]).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        ["hidden character U+200B in the URL of request \"n.yml\" that a script ran"]
    );
}

// What a ran request could not resolve reaches the script without the hidden-character note
// the same error carries on the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ran_request_that_does_not_resolve_tells_the_script_no_hidden_character() {
    let s = accepting().await;
    let gql = "info:\n  name: G\n  type: graphql\n  seq: 2\ngraphql:\n  url: http://127.0.0.1:1/graphql\n  body:\n    query: \"{ me }\"\n    variables: '{\"a\":\u{200b}1}'\n";
    let bad = request("GET", "http://127.0.0.1:1\u{200b}/a", "", "");
    let code = r#"const g = await bru.runRequest("gql");
const u = await bru.runRequest("bad");
const all = JSON.stringify([g, u]);
console.log(/hidden|U\+200B/i.test(all) ? "LEAK " + all : "nothing");
console.log(g.message);
console.log(u.message);"#;
    let files = [("gql.yml", gql), ("bad.yml", bad.as_str())];
    let result = ran(&s, code, &files).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        console(&result),
        [
            "log:nothing",
            "log:Failed to parse GraphQL variables: expected value at line 1 column 6",
            "log:`http://127.0.0.1:1\u{200b}/a` is not a valid URL",
        ]
    );

    // The same two files resolved on the host keep the note.
    let dir = crate::common::write_tree(&[
        ("opencollection.yml", crate::common::ROOT),
        ("gql.yml", gql),
        ("bad.yml", bad.as_str()),
    ]);
    let c = apinata_core::Collection::open(dir.path()).expect("opens");
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).expect("ctx");
    let said = |rel: &str| {
        apinata_core::resolve(crate::common::request(&c, rel), &ctx)
            .expect_err("bad")
            .to_string()
    };
    assert!(
        said("gql.yml").ends_with(", which is hidden character U+200B"),
        "{}",
        said("gql.yml")
    );
    assert!(
        said("bad.yml").ends_with("(hidden character U+200B before its path)"),
        "{}",
        said("bad.yml")
    );
}
